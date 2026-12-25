# Changelog

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.1.0] - Unreleased

Initial release.

### Added

- `scan`: stream advertisements, filtered by name or address.
- `info`: list a device's GATT services and characteristics.
- `read`, `write`, and `watch`: read a characteristic, write it, or stream its
  notifications.
- Table output, and newline-delimited JSON with `-o json`.
- Linux support (BlueZ). macOS and Windows compile but have not been tested on
  hardware.
