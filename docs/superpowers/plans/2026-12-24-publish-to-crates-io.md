# Publish blue-crab 0.1.0 to crates.io: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix the defects that would ship in 0.1.0, get CI green, and publish `blue-crab` so that `cargo install blue-crab` works.

**Architecture:** No restructuring. Four small behavior fixes, one dependency swap contained in `src/output.rs`, package metadata, docs, and CI coverage for what a release depends on. Tasks 1-6 land in one PR; Task 7 is the release, run by the owner.

**Tech Stack:** Rust 2024 edition, MSRV 1.88, btleplug 0.13, clap 4, tokio 1, jiff 1 (replaces chrono).

**Spec:** The request "polish the repo and publish to crates.io"; there is no separate design doc.

## Global Constraints

- `rust-version` stays `1.88`; `cargo +1.88 check --locked --all-targets` must pass.
- `unsafe_code = "forbid"` stays. Clippy runs with `-D warnings`.
- JSON output keeps its current keys and its time format (`2026-12-24T22:37:59.011240432-08:00`).
- Exit codes stay: 0 ok, 1 runtime error, 2 usage, 130 interrupted.
- Start from commit `19d2fb7`, not from the main checkout's working copy, which does not compile (see Decisions).

## Rehearsal evidence

Tasks 1-4 were applied together to a scratch clone of `19d2fb7` on 2026-12-24 (rustc 1.100.1). Tasks 5 and 6 were not applied; the commands Task 6 adds to CI were run locally, not on GitHub Actions.

| Check | At `19d2fb7` | With Tasks 1-4 |
|---|---|---|
| `cargo test --locked` | 57 pass | 63 pass |
| ThreadSanitizer (`make race` equivalent) | pass | pass |
| `cargo clippy -D warnings` | **fails** (`double_must_use`) | pass |
| `cargo audit` | **3 vulnerabilities**, 5 warnings | clean |
| MSRV 1.88 check | pass | pass |
| Clippy for Windows (gnu) and macOS (arm64) | pass, with `double_must_use` allowed | pass |
| `cargo publish --dry-run` | **refused** (`publish = false`) | pass, 25 files, 42.7 KiB |
| Install from the unpacked `.crate` | not run | installs and runs |
| Live scan on a Linux adapter | works | works, same JSON keys and time format |

Not tested: `info`, `read`, `write` and `watch` against a real device; anything at runtime on macOS or Windows.

## Decisions for the owner

1. **License.** The plan assumes `MIT OR Apache-2.0`, the Rust convention. There is no license today, and crates.io requires one.
2. **Repository visibility.** The GitHub repo is private. The plan makes it public before publishing, otherwise the crate's repository link is a 404. Publishing exposes the source either way.
3. **Library API.** The package has a library target, so its modules appear on docs.rs. The plan keeps it and documents it as unsupported, so 0.x releases may change it freely.
4. **The uncommitted edit in the main checkout.** `src/ble/connect.rs` is missing the `}` that closes `disconnect`, so that checkout does not compile. It looks accidental. To discard it: `git restore src/ble/connect.rs`.

## Review Focus

- A device name containing emoji, accents or an apostrophe: printed unchanged, not escaped (test in Task 2).
- A hex argument with a bare prefix (`0x`, `0x 01`): usage error, never an empty or shortened write (test in Task 1).
- `--timeout` with an absurd value: waits, never panics (test in Task 3).
- A system clock before 1970 or outside jiff's range: a timestamp is still printed, no panic (test in Task 4).
- The peer drops off during `watch` on Linux: a person expects an error, but the command waits silently because btleplug's BlueZ stream never ends. Documented in Task 5, not fixed here.

---

### Task 1: Reject hex values that are not whole bytes

`blue-crab write <addr> <uuid> "0x1 0x2"` currently parses to the single byte `0x12` and would send it to the device.

**Files:**
- Modify: `src/cli/peer.rs` (`parse_hex_bytes` and its tests)

**Interfaces:**
- Produces: `fn parse_hex_bytes(input: &str) -> Result<HexBytes, String>` (unchanged signature)

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn parse_hex_bytes_rejects_groups_that_are_not_whole_bytes() {
    for input in ["0x1 0x2", "1 2", "1:2", "0x", "0x 01", "10x2"] {
        let err = parse_hex_bytes(input).expect_err(input);
        assert!(err.starts_with("parsing hex value: "), "{err}");
    }
}
```

- [ ] **Step 2: Run it:** `cargo test --locked --lib parse_hex_bytes`. Expected: the new test fails on `"0x1 0x2"`.
- [ ] **Step 3: Implement.** Split on `[' ', ':', '-']` and skip empty groups. For each group, strip one leading `0x` or `0X`, reject it if nothing is left, then `hex::decode` it and append. Errors read `parsing hex value: {group:?}: {e}`. An entirely empty argument stays valid (a zero-length write).
- [ ] **Step 4: Run it again.** Expected: all `parse_hex_bytes` tests pass, including the existing accepted notations.
- [ ] **Step 5: Commit:** `fix: reject hex values that are not whole bytes`

### Task 2: Escape control characters in advertised names

Advertised names come from any nearby device and are printed raw in table output. A name can carry terminal escape sequences or a newline that forges a row. JSON output is unchanged.

**Files:**
- Modify: `src/output.rs` (`Writer::scan_event`, new helper, tests)

**Interfaces:**
- Produces: `fn push_printable(out: &mut String, text: &str)` (private)

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn printable_text_escapes_only_unsafe_characters() {
    let cases = [
        ("\u{1b}[2Jx", "\\u{1b}[2Jx"),
        ("a\nb", "a\\u{a}b"),
        ("\u{9b}m", "\\u{9b}m"),
        ("\u{202e}gpj", "\\u{202e}gpj"),
        ("Danny's \u{2764}\u{fe0f} caf\u{e9}", "Danny's \u{2764}\u{fe0f} caf\u{e9}"),
    ];
    for (input, want) in cases {
        let mut out = String::new();
        push_printable(&mut out, input);
        assert_eq!(out, want, "{input:?}");
    }
}
```

- [ ] **Step 2: Add a test through the writer,** `scan_event_table_escapes_device_name`: render an event named `"evil\nrow\u{1b}[2J"` as a table; assert the output has exactly 2 lines (header and row) and contains no `\u{1b}`.
- [ ] **Step 3: Run them:** `cargo test --locked --lib output`. Expected: does not compile, `push_printable` not found.
- [ ] **Step 4: Implement.** Escape with `char::escape_unicode` when `c.is_control()` or `c` is one of `\u{200e}`, `\u{200f}`, `\u{2028}..=\u{202e}`, `\u{2066}..=\u{2069}`; push everything else as is. Do not use `escape_debug`: it also escapes apostrophes and emoji variation selectors. Use the helper for `local_name` in the table branch.
- [ ] **Step 5: Run them again.** Expected: pass.
- [ ] **Step 6: Commit:** `fix: escape control characters in advertised names`

### Task 3: Connect deadline, `--version`, and the clippy failure

`Session::connect` computes `Instant::now() + timeout`, which panics when `--timeout` is very large. `blue-crab --version` is a usage error today.

**Files:**
- Modify: `src/ble/session.rs`, `src/cli/mod.rs`
- Test: `src/ble/session.rs` (new `tests` module), `tests/cli.rs`

**Interfaces:**
- Produces: `fn deadline_after(timeout: Duration) -> Instant` (private to `session.rs`, `tokio::time::Instant`)

- [ ] **Step 1: Write the failing tests**

```rust
// src/ble/session.rs
#[test]
fn deadline_after_accepts_any_duration() {
    let now = Instant::now();
    assert!(deadline_after(Duration::from_secs(10)) >= now + Duration::from_secs(10));
    assert!(deadline_after(Duration::MAX) > now + Duration::from_secs(3_600));
}

// tests/cli.rs
#[test]
fn version_flag_matches_version_command() {
    let flag = blue_crab(&["--version"]);
    assert_eq!(flag.status.code(), Some(0), "stderr: {}", stderr(&flag));
    assert_eq!(flag.stdout, blue_crab(&["version"]).stdout);
}
```

- [ ] **Step 2: Run them:** `cargo test --locked`. Expected: does not compile, `deadline_after` not found.
- [ ] **Step 3: Implement.** `deadline_after` uses `checked_add` and falls back to 30 years from now; call it in `Session::connect`. Add `version = VERSION` to the `#[command(...)]` attribute on `Cli`. Delete `#[must_use]` from `cli::run`, because `ExitCode` is already `must_use`.
- [ ] **Step 4: Verify:** `cargo test --locked && cargo clippy --locked --all-targets -- -D warnings`. Expected: both pass.
- [ ] **Step 5: Commit:** `fix: accept any connect timeout, add --version, fix clippy`

### Task 4: Dependencies and package metadata

`serde_json` 1.0.154 has three RustSec advisories, which is what fails CI on the open Dependabot PRs. `chrono` is flagged unmaintained (RUSTSEC-2026-0543) and is used only in `src/output.rs`. The advisory names jiff as an alternative.

**Files:**
- Modify: `Cargo.toml`, `Cargo.lock`, `src/output.rs`
- Create: `LICENSE-MIT`, `LICENSE-APACHE`

**Interfaces:**
- Produces, all private to `output.rs`: `fn timestamp(time: SystemTime) -> Timestamp`, `fn local_time(time: SystemTime) -> String`, `fn clock(time: SystemTime) -> String`

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn times_render_for_any_clock_value() {
    let before_epoch = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
    for time in [SystemTime::UNIX_EPOCH, before_epoch, SystemTime::now()] {
        let text = local_time(time);
        assert_eq!(text.as_bytes()[text.len() - 3], b':', "numeric offset: {text}");
        assert!(!text.contains('['), "no zone annotation: {text}");
        assert_eq!(clock(time).len(), "22:34:14.868".len());
    }
}
```

- [ ] **Step 2: Swap the dependency.** Remove `chrono`, add `jiff = "1"`, and change the two JSON `time` fields to `String`. jiff 1.x names differ from 0.2 examples found online: the type is `ZonedDateTime`, not `Zoned`.
  - `timestamp`: `Timestamp::try_from(time)`, falling back to `Timestamp::UNIX_EPOCH`
  - `local_time`: `ts.display_with_offset(TimeZone::system().to_offset(ts)).to_string()`
  - `clock`: `ZonedDateTime::new(ts, TimeZone::system()).strftime("%H:%M:%S%.3f").to_string()`
- [ ] **Step 3: Update the manifest.** Delete `publish = false`, then set:

```toml
description = "Bluetooth Low Energy diagnostics CLI: scan, enumerate GATT, read, write, and watch characteristics"
license = "MIT OR Apache-2.0"
repository = "https://github.com/danny-oneal/blue-crab"
keywords = ["bluetooth", "ble", "gatt", "diagnostics", "cli"]
categories = ["command-line-utilities", "hardware-support"]
exclude = ["/.github/", "/docs/", "/Makefile", "/clippy.toml"]
```

- [ ] **Step 4: Add both license files** with the standard texts; the MIT copyright line is `Copyright (c) 2026 Danny O'Neal`.
- [ ] **Step 5: Run `cargo update`.** Expected: `serde_json` at 1.0.157 or later and no yanked packages.
- [ ] **Step 6: Verify**

```bash
cargo test --locked
cargo audit                                  # no vulnerabilities, no warnings
cargo +1.88 check --locked --all-targets
```

- [ ] **Step 7: Commit:** `build: replace chrono, update dependencies, add package metadata`
- [ ] **Step 8: Verify the package:** `cargo publish --dry-run --locked`. Expected: `aborting upload due to dry run`, with no metadata or yanked warnings. This needs a clean tree, so it follows the commit.

### Task 5: README, changelog, crate docs

The README is the crates.io landing page, and it currently opens with a note about internal module boundaries and has no install instructions.

**Files:**
- Modify: `README.md`, `src/lib.rs`
- Create: `CHANGELOG.md`

- [ ] **Step 1: README opening.** Replace the first paragraph with: "A command-line tool for inspecting Bluetooth Low Energy devices: scan for advertisers, list GATT services, and read, write, or watch characteristics." Move the `src/ble` sentence to the Build section.
- [ ] **Step 2: Add an Install section** before Commands: `cargo install blue-crab`, Rust 1.88 or newer, and on Debian/Ubuntu `sudo apt install libdbus-1-dev pkg-config` first.
- [ ] **Step 3: Correct the platform and limitation notes.**
  - macOS and Windows: "compiles and is linted in CI; not tested on hardware".
  - Known limitations, new bullet: "On Linux, `watch` does not notice when the device disconnects; it waits until interrupted."
  - `write` values: each separated group must be whole bytes (`01 ff`, not `1 ff`).
- [ ] **Step 4: Add a License section** naming both licenses and linking to both files.
- [ ] **Step 5: `src/lib.rs`.** Append to the crate docs: "The library exists to support the binary. Its API is not covered by semantic versioning and may change in any release."
- [ ] **Step 6: `CHANGELOG.md`** in Keep a Changelog format with one `0.1.0` entry listing the commands and supported platforms.
- [ ] **Step 7: Verify:** `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked`. Expected: no warnings.
- [ ] **Step 8: Commit:** `docs: prepare README and changelog for release`

### Task 6: CI covers what a release depends on

Today the audit step runs before lint in one job, so an advisory hides lint failures. Nothing checks packaging, macOS or Windows.

**Files:**
- Modify: `.github/workflows/ci.yml`

- [ ] **Step 1: Move the audit** (install step and `make vuln-check`) out of `verify` into its own `audit` job. It needs no system packages.
- [ ] **Step 2: Add a `platforms` job** with matrix `[macos-latest, windows-latest]`: checkout, stable toolchain with clippy, rust-cache, then `cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`.
- [ ] **Step 3: Add a `package` job** on ubuntu with the D-Bus packages: `cargo publish --dry-run --locked`, then `cargo doc --no-deps --locked` with `RUSTDOCFLAGS: -D warnings`.
- [ ] **Step 4: Commit:** `ci: check packaging, macOS and Windows; separate the audit`
- [ ] **Step 5: Push and open a PR.** Expected: every job green. The macOS and Windows test runs are new; only their lint was rehearsed.

### Task 7: Release (owner)

Publishing is permanent: a version can be yanked but never deleted or replaced, and the name is claimed for good. `blue-crab` returned 404 on crates.io (available) on 2026-12-24.

- [ ] **Step 1: Hardware check** from the PR branch, against a device you own. Use a characteristic that is safe to write.

```bash
cargo run --release -- scan --duration 10s
cargo run --release -- info  <addr>
cargo run --release -- read  <addr> <uuid>
cargo run --release -- write <addr> <uuid> "<hex>"
cargo run --release -- watch <addr> <uuid>     # Ctrl-C: exits 0 and disconnects
```

- [ ] **Step 2: Merge the PR** and confirm CI is green on `main`. Close any Dependabot PRs the lockfile update made obsolete.
- [ ] **Step 3: Make the GitHub repo public,** then set its description and topics. A keyword search of the history for keys and passwords found none; it was not a full secret scan.
- [ ] **Step 4: Check the crates.io account:** a verified email and a token that can publish new crates (`cargo login` if needed). A credentials file exists on this machine; its validity was not tested.
- [ ] **Step 5: Publish from a clean `main`**

```bash
git switch main && git pull && git status --short    # must print nothing
cargo publish --dry-run --locked
cargo publish --locked
```

- [ ] **Step 6: Verify the published crate**

```bash
cargo install blue-crab --locked --root "$(mktemp -d)"   # then run <root>/bin/blue-crab --version
```

Expected: `blue-crab 0.1.0`. Check that <https://docs.rs/blue-crab> built; btleplug 0.13.5 builds there.

- [ ] **Step 7: Tag the published commit**

```bash
git tag -a v0.1.0 -m "blue-crab 0.1.0" && git push origin v0.1.0
gh release create v0.1.0 --title "blue-crab 0.1.0" --notes-file CHANGELOG.md
```

**If something is wrong after publishing:** fix it, bump to 0.1.1 and publish again. Use `cargo yank --version 0.1.0 blue-crab` only if 0.1.0 is harmful to install.

## Left out on purpose

- Ending `watch` when the peer disconnects: needs disconnect-event handling and real-device testing. Best first candidate for 0.2.
- JSON fields for service UUIDs, service data, TX power and address type: already collected, never printed. Adding them later is backward compatible.
- Automated releases through crates.io trusted publishing: worth adding after the first manual release.
