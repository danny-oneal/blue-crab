# blue-crab

A command-line tool for inspecting Bluetooth Low Energy devices: scan for
advertisers, list GATT services, and read, write, or watch characteristics.

## Install

On Debian/Ubuntu, install the D-Bus development headers first:

```
sudo apt install libdbus-1-dev pkg-config
```

Then, with Rust 1.88 or newer:

```
cargo install blue-crab
```

## Commands

```
blue-crab scan  [--duration 10s] [--name foo] [--addr AA:BB:..]   # stream advertisements
blue-crab info  <addr>                                            # enumerate GATT services/characteristics
blue-crab read  <addr> <char-uuid>                                # read a value (hex dump)
blue-crab write <addr> <char-uuid> <hex>  [--no-response]         # write a value
blue-crab watch <addr> <char-uuid>                                # stream notifications
blue-crab version
```

Global flags: `--adapter` (linux, e.g. `hci1`), `-o table|json` (json is
newline-delimited for streaming commands, so `blue-crab scan -o json | jq`
works), `--timeout` (locate + connect), `-v` (debug logs; `RUST_LOG`
overrides). Characteristic UUIDs accept full 128-bit or 16-bit short form
(`2a37`, `0x180D`). Diagnostic data goes to stdout, logs to stderr. Exit
codes: 0 ok, 1 runtime error, 2 usage, 130 interrupted. Stopping `scan` or
`watch` with Ctrl-C is a normal exit (0).

Arguments are validated before any Bluetooth activity, so a malformed
address, UUID, hex value, or duration is reported as a usage error. Values
for `write` may be separated by spaces, colons, or dashes, but each group must
be whole bytes: `01 ff`, not `1 ff`.

## Build

Requires Rust 1.88 or newer. On Linux, the D-Bus development headers are
also needed (`libdbus-1-dev` and `pkg-config` on Debian/Ubuntu). These
commands need a clone of the
[repository](https://github.com/danny-oneal/blue-crab); the Makefile is not
part of the published package.

```
make build          # bin/blue-crab, version injected from git describe
make test           # unit and CLI tests (no Bluetooth hardware required)
make race           # tests under ThreadSanitizer (nightly + rust-src)
make vuln-check     # RustSec advisory scan (cargo install cargo-audit)
make lint           # rustfmt check + clippy with warnings denied
make pre-flight     # test, race, vuln-check, lint
```

`src/ble` is the only module that uses
[btleplug](https://docs.rs/btleplug) directly, so upstream API changes stay
contained there. The crate also builds as a library, but only to support the
binary: its API is unsupported and may change in any release.

## Platform notes

- **Linux** (primary target): BlueZ over D-Bus. `bluetoothd` must be running
  and your user needs Bluetooth permissions.
- **macOS**: CoreBluetooth; device "addresses" are per-host CoreBluetooth
  UUIDs, not MACs. The terminal application needs Bluetooth permission.
  Compiles and is linted in CI; not tested on hardware.
- **Windows**: WinRT. Compiles and is linted in CI; not tested on hardware.

## Behavior notes and known limitations

- Platform events are bridged into bounded buffers. When output cannot keep
  up, events are dropped and counted (a warning reports the count) rather
  than stalling the platform's event delivery.
- `scan` prints one line per advertisement report surfaced by the platform
  stack. BlueZ reports changes to a device's RSSI or advertised data, so the
  line rate tracks how often those values change.
- Connecting requires the platform to know the device. If it does not, a
  scan runs until the device is seen; `--timeout` covers both phases.
- A connection attempt that times out or is interrupted is cancelled with a
  disconnect request, and closed in the background if it succeeds late.
- On Linux, ATT error codes reported by BlueZ (`... ATT error: 0x0e`) are
  decoded into their specification name and description.
- `info` lists service and characteristic UUIDs and the negotiated MTU.
- `watch` does not notice when the device disconnects; it waits until
  interrupted.
- On Linux, connecting to a device that has been located fails after 30
  seconds, even with a longer `--timeout`.
- If several services expose the same characteristic UUID, `read`, `write`,
  and `watch` use the first match.
- Control characters in advertised names are escaped in table and JSON output,
  since any nearby device can choose its own name.

Roadmap: `advertise` (peripheral mode), UUID→name lookup for standard
services/characteristics, characteristic property flags in `info`.

## License

Licensed under the [MIT License](LICENSE).
