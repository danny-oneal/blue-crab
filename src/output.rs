//! Rendering of diagnostic results.
//!
//! Results are written either as a human-readable table or as JSON. JSON is
//! newline-delimited, one object per record, so streaming commands can be
//! piped into line-oriented tools such as `jq`.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::SystemTime;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use serde::Serialize;
use uuid::Uuid;

use crate::ble::{GattInfo, Notification, ScanEvent};

/// Selects how results are rendered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Format {
    /// Human-readable columns.
    #[default]
    Table,
    /// Newline-delimited JSON.
    Json,
}

/// Renders results in one [`Format`].
///
/// Each record is assembled in memory and written with a single call, then
/// flushed, so records are never interleaved and streaming output appears
/// promptly.
#[derive(Debug)]
pub struct Writer<W> {
    out: W,
    format: Format,
    headed: bool,
    line: String,
}

#[derive(Serialize)]
struct ManufacturerJson {
    company_id: u16,
    data_hex: String,
}

#[derive(Serialize)]
struct ScanEventJson<'a> {
    time: String,
    address: &'a str,
    rssi: i16,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    manufacturer_data: Vec<ManufacturerJson>,
}

#[derive(Serialize)]
struct ServiceJson<'a> {
    uuid: Uuid,
    characteristics: &'a [Uuid],
}

#[derive(Serialize)]
struct GattJson<'a> {
    address: &'a str,
    mtu: u16,
    services: Vec<ServiceJson<'a>>,
}

#[derive(Serialize)]
struct ValueJson<'a> {
    address: &'a str,
    characteristic: Uuid,
    length: usize,
    data_hex: String,
}

#[derive(Serialize)]
struct NotificationJson<'a> {
    time: String,
    address: &'a str,
    characteristic: Uuid,
    data_hex: String,
}

impl<W: Write> Writer<W> {
    /// Returns a writer rendering to `out`.
    pub fn new(out: W, format: Format) -> Self {
        Self {
            out,
            format,
            headed: false,
            line: String::new(),
        }
    }

    /// Consumes the writer, returning the underlying output.
    pub fn into_inner(self) -> W {
        self.out
    }

    /// Renders one advertisement: a table row (preceded by a header on the
    /// first call) or one JSON line.
    ///
    /// # Errors
    ///
    /// Returns any error from the underlying output.
    pub fn scan_event(&mut self, ev: &ScanEvent) -> io::Result<()> {
        if self.format == Format::Json {
            return self.emit_json(&ScanEventJson {
                time: local_time(ev.time),
                address: &ev.address,
                rssi: ev.rssi,
                name: ev.local_name.as_deref(),
                manufacturer_data: ev
                    .manufacturer_data
                    .iter()
                    .map(|m| ManufacturerJson {
                        company_id: m.company_id,
                        data_hex: hex::encode(&m.data),
                    })
                    .collect(),
            });
        }

        self.line.clear();
        if !self.headed {
            let _ = writeln!(
                self.line,
                "{:<12}  {:<17}  {:>8}  NAME / DATA",
                "TIME", "ADDRESS", "RSSI"
            );
            self.headed = true;
        }
        let _ = write!(
            self.line,
            "{:<12}  {:<17}  {:>4} dBm  ",
            clock(ev.time),
            ev.address,
            ev.rssi
        );
        push_printable(&mut self.line, ev.local_name.as_deref().unwrap_or_default());
        for m in &ev.manufacturer_data {
            let _ = write!(
                self.line,
                " [mfg 0x{:04x} {}]",
                m.company_id,
                hex::encode(&m.data)
            );
        }
        self.line.push('\n');
        self.flush_line()
    }

    /// Renders a full service and characteristic enumeration.
    ///
    /// # Errors
    ///
    /// Returns any error from the underlying output.
    pub fn gatt(&mut self, address: &str, info: &GattInfo) -> io::Result<()> {
        if self.format == Format::Json {
            return self.emit_json(&GattJson {
                address,
                mtu: info.mtu,
                services: info
                    .services
                    .iter()
                    .map(|s| ServiceJson {
                        uuid: s.uuid,
                        characteristics: &s.characteristics,
                    })
                    .collect(),
            });
        }

        self.line.clear();
        let _ = writeln!(self.line, "device {address}  (MTU {})", info.mtu);
        for s in &info.services {
            let _ = writeln!(self.line, "service {}", s.uuid);
            for c in &s.characteristics {
                let _ = writeln!(self.line, "  characteristic {c}");
            }
        }
        self.flush_line()
    }

    /// Renders a characteristic value that was read.
    ///
    /// # Errors
    ///
    /// Returns any error from the underlying output.
    pub fn value(&mut self, address: &str, characteristic: Uuid, data: &[u8]) -> io::Result<()> {
        if self.format == Format::Json {
            return self.emit_json(&ValueJson {
                address,
                characteristic,
                length: data.len(),
                data_hex: hex::encode(data),
            });
        }

        self.line.clear();
        let _ = writeln!(
            self.line,
            "{address}  {characteristic}  ({} bytes)",
            data.len()
        );
        hex_dump(&mut self.line, data);
        self.flush_line()
    }

    /// Renders one received notification.
    ///
    /// # Errors
    ///
    /// Returns any error from the underlying output.
    pub fn notification(
        &mut self,
        address: &str,
        characteristic: Uuid,
        n: &Notification,
    ) -> io::Result<()> {
        if self.format == Format::Json {
            return self.emit_json(&NotificationJson {
                time: local_time(n.time),
                address,
                characteristic,
                data_hex: hex::encode(&n.data),
            });
        }

        self.line.clear();
        let _ = writeln!(self.line, "{:<12}  {}", clock(n.time), hex::encode(&n.data));
        self.flush_line()
    }

    fn emit_json<T: Serialize>(&mut self, value: &T) -> io::Result<()> {
        let json = serde_json::to_string(value).map_err(io::Error::other)?;
        self.line.clear();
        // serde_json leaves some control characters raw. They can only occur
        // inside strings, where a \u escape denotes the same character.
        for c in json.chars() {
            if is_unsafe_to_print(c) {
                let _ = write!(self.line, "\\u{:04x}", u32::from(c));
            } else {
                self.line.push(c);
            }
        }
        self.line.push('\n');
        self.flush_line()
    }

    fn flush_line(&mut self) -> io::Result<()> {
        self.out.write_all(self.line.as_bytes())?;
        self.out.flush()
    }
}

/// Reports whether `c` could drive or disguise terminal output: controls, line
/// separators, and bidirectional marks and overrides.
fn is_unsafe_to_print(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// Appends `text` to `out`, escaping characters that are unsafe to print.
/// Advertised names are chosen by the remote device and are not trusted.
fn push_printable(out: &mut String, text: &str) {
    for c in text.chars() {
        if is_unsafe_to_print(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
}

/// Converts `time` to a timestamp, substituting the Unix epoch for clock
/// values outside the representable range.
fn timestamp(time: SystemTime) -> Timestamp {
    Timestamp::try_from(time).unwrap_or(Timestamp::UNIX_EPOCH)
}

/// Formats a timestamp as RFC 3339 with the local UTC offset.
fn local_time(time: SystemTime) -> String {
    let ts = timestamp(time);
    let offset = TimeZone::system().to_offset(ts);
    ts.display_with_offset(offset).to_string()
}

/// Formats a timestamp as local wall-clock time with millisecond precision.
fn clock(time: SystemTime) -> String {
    ZonedDateTime::new(timestamp(time), TimeZone::system())
        .strftime("%H:%M:%S%.3f")
        .to_string()
}

/// Appends a canonical hex dump of `data` to `out`: offset, sixteen bytes in
/// hex split into two groups of eight, and the printable ASCII rendering.
fn hex_dump(out: &mut String, data: &[u8]) {
    for (line, chunk) in data.chunks(16).enumerate() {
        let _ = write!(out, "{:08x}  ", line * 16);
        for i in 0..16 {
            match chunk.get(i) {
                Some(b) => {
                    let _ = write!(out, "{b:02x} ");
                }
                None => out.push_str("   "),
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push_str(" |");
        out.extend(chunk.iter().map(|&b| {
            if b.is_ascii_graphic() || b == b' ' {
                char::from(b)
            } else {
                '.'
            }
        }));
        out.push_str("|\n");
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::ble::{ManufacturerData, ServiceInfo, uuid_from_u16};

    fn render(format: Format, f: impl FnOnce(&mut Writer<Vec<u8>>) -> io::Result<()>) -> String {
        let mut w = Writer::new(Vec::new(), format);
        f(&mut w).expect("render");
        String::from_utf8(w.into_inner()).expect("utf-8 output")
    }

    fn scan_event() -> ScanEvent {
        ScanEvent {
            time: SystemTime::now(),
            address: "AA:BB:CC:DD:EE:FF".to_owned(),
            address_random: false,
            rssi: -67,
            tx_power: None,
            local_name: Some("thermometer".to_owned()),
            service_uuids: Vec::new(),
            service_data: Vec::new(),
            manufacturer_data: vec![ManufacturerData {
                company_id: 0x004c,
                data: vec![0x02, 0x15],
            }],
        }
    }

    #[test]
    fn scan_event_table_prints_header_once() {
        let ev = scan_event();
        let mut w = Writer::new(Vec::new(), Format::Table);
        w.scan_event(&ev).expect("first row");
        w.scan_event(&ev).expect("second row");
        let out = String::from_utf8(w.into_inner()).expect("utf-8");

        for want in [
            "ADDRESS",
            "AA:BB:CC:DD:EE:FF",
            " -67 dBm",
            "thermometer",
            "[mfg 0x004c 0215]",
        ] {
            assert!(out.contains(want), "table output missing {want:?}:\n{out}");
        }
        assert_eq!(out.matches("ADDRESS").count(), 1, "header repeated:\n{out}");
        assert_eq!(out.lines().count(), 3);
    }

    #[test]
    fn scan_event_table_escapes_device_name() {
        let mut ev = scan_event();
        ev.local_name = Some("evil\nrow\u{1b}[2J".to_owned());
        let out = render(Format::Table, |w| w.scan_event(&ev));

        assert_eq!(out.lines().count(), 2, "{out:?}");
        assert!(!out.contains('\u{1b}'), "{out:?}");
    }

    #[test]
    fn scan_event_json_escapes_device_name_without_changing_it() {
        let name = "\u{1b}[2J\u{9b}m\u{7f}\u{202e} Danny's caf\u{e9} \u{2764}\u{fe0f}";
        let mut ev = scan_event();
        ev.local_name = Some(name.to_owned());
        let out = render(Format::Json, |w| w.scan_event(&ev));

        assert!(
            !out.trim_end().chars().any(is_unsafe_to_print),
            "raw control character: {out:?}"
        );
        assert!(out.contains("caf\u{e9}"), "{out:?}");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(parsed["name"], name);
    }

    #[test]
    fn scan_event_json_is_one_line() {
        let mut ev = scan_event();
        ev.rssi = -50;
        ev.local_name = None;
        ev.manufacturer_data.clear();
        let out = render(Format::Json, |w| w.scan_event(&ev));

        assert!(
            out.ends_with('\n') && out.matches('\n').count() == 1,
            "{out:?}"
        );
        let json: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(json["rssi"], -50);
        assert_eq!(json["address"], "AA:BB:CC:DD:EE:FF");
        assert!(
            json.get("name").is_none(),
            "empty name should be omitted: {out}"
        );
        assert!(json.get("manufacturer_data").is_none(), "{out}");
        assert!(json["time"].is_string());
    }

    #[test]
    fn scan_event_json_encodes_manufacturer_data() {
        let out = render(Format::Json, |w| w.scan_event(&scan_event()));
        let json: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(json["name"], "thermometer");
        assert_eq!(json["manufacturer_data"][0]["company_id"], 0x004c);
        assert_eq!(json["manufacturer_data"][0]["data_hex"], "0215");
    }

    fn gatt_info() -> GattInfo {
        GattInfo {
            mtu: 247,
            services: vec![ServiceInfo {
                uuid: uuid_from_u16(0x180d),
                characteristics: vec![uuid_from_u16(0x2a37)],
            }],
        }
    }

    #[test]
    fn gatt_table_lists_services_and_characteristics() {
        let out = render(Format::Table, |w| w.gatt("AA:BB:CC:DD:EE:FF", &gatt_info()));
        assert_eq!(
            out,
            "device AA:BB:CC:DD:EE:FF  (MTU 247)\n\
             service 0000180d-0000-1000-8000-00805f9b34fb\n\
             \x20 characteristic 00002a37-0000-1000-8000-00805f9b34fb\n"
        );
    }

    #[test]
    fn gatt_json_includes_empty_characteristic_lists() {
        let mut info = gatt_info();
        info.services[0].characteristics.clear();
        let out = render(Format::Json, |w| w.gatt("AA:BB:CC:DD:EE:FF", &info));
        let json: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(json["mtu"], 247);
        assert_eq!(
            json["services"][0]["characteristics"],
            serde_json::json!([])
        );
    }

    #[test]
    fn value_table_includes_hex_dump() {
        let out = render(Format::Table, |w| {
            w.value("AA:BB:CC:DD:EE:FF", uuid_from_u16(0x2a37), b"hi")
        });
        assert!(out.contains("(2 bytes)"), "{out}");
        assert!(out.contains("|hi|"), "{out}");
    }

    #[test]
    fn value_json_reports_length_and_hex() {
        let out = render(Format::Json, |w| {
            w.value("AA:BB:CC:DD:EE:FF", uuid_from_u16(0x2a37), &[0xde, 0xad])
        });
        let json: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
        assert_eq!(
            json["characteristic"],
            "00002a37-0000-1000-8000-00805f9b34fb"
        );
        assert_eq!(json["length"], 2);
        assert_eq!(json["data_hex"], "dead");
    }

    #[test]
    fn notification_table_prints_hex() {
        let n = Notification {
            time: SystemTime::now(),
            data: vec![0x01, 0xff],
        };
        let out = render(Format::Table, |w| {
            w.notification("AA", uuid_from_u16(0x2a37), &n)
        });
        assert!(out.ends_with("  01ff\n"), "{out:?}");
    }

    #[test]
    fn hex_dump_matches_canonical_layout() {
        let mut out = String::new();
        hex_dump(&mut out, b"0123456789abcdefXYZ\x00");
        assert_eq!(
            out,
            "00000000  30 31 32 33 34 35 36 37  38 39 61 62 63 64 65 66  |0123456789abcdef|\n\
             00000010  58 59 5a 00                                       |XYZ.|\n"
        );
    }

    #[test]
    fn hex_dump_of_empty_input_is_empty() {
        let mut out = String::new();
        hex_dump(&mut out, &[]);
        assert_eq!(out, "");
    }

    #[test]
    fn format_parses_from_flag_values() {
        use clap::ValueEnum as _;
        assert_eq!(Format::from_str("json", false), Ok(Format::Json));
        assert_eq!(Format::from_str("table", false), Ok(Format::Table));
        assert!(Format::from_str("yaml", false).is_err());
    }

    #[test]
    fn printable_text_escapes_only_unsafe_characters() {
        let cases = [
            ("\u{1b}[2Jx", "\\u{1b}[2Jx"),
            ("a\nb", "a\\u{a}b"),
            ("\u{9b}m", "\\u{9b}m"),
            ("\u{202e}gpj", "\\u{202e}gpj"),
            ("\u{61c}x", "\\u{61c}x"),
            (
                "Danny's \u{2764}\u{fe0f} caf\u{e9}",
                "Danny's \u{2764}\u{fe0f} caf\u{e9}",
            ),
        ];
        for (input, want) in cases {
            let mut out = String::new();
            push_printable(&mut out, input);
            assert_eq!(out, want, "{input:?}");
        }
    }

    #[test]
    fn times_render_for_any_clock_value() {
        let before_epoch = SystemTime::UNIX_EPOCH - Duration::from_secs(1);
        let past_year_9999 = SystemTime::UNIX_EPOCH + Duration::from_secs(400_000_000_000);
        for time in [
            SystemTime::UNIX_EPOCH,
            before_epoch,
            past_year_9999,
            SystemTime::now(),
        ] {
            let text = local_time(time);
            assert_eq!(
                text.as_bytes()[text.len() - 3],
                b':',
                "numeric offset: {text}"
            );
            assert!(!text.contains('['), "no zone annotation: {text}");
            assert_eq!(clock(time).len(), "22:34:14.868".len());
        }
    }
}
