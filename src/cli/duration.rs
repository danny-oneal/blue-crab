use std::time::Duration;

/// Parses a duration such as `"10s"`, `"1m30s"`, `"250ms"`, or `"1.5h"`.
///
/// The input is a sequence of decimal numbers, each with an optional
/// fraction and a unit suffix (`ns`, `us`, `µs`, `ms`, `s`, `m`, `h`). The
/// bare value `"0"` is also accepted.
///
/// # Errors
///
/// Returns a description of the problem if `input` is not a valid duration.
pub(crate) fn parse_duration(input: &str) -> Result<Duration, String> {
    if input == "0" {
        return Ok(Duration::ZERO);
    }
    if input.is_empty() {
        return Err("empty duration".to_owned());
    }

    let mut rest = input;
    let mut total_nanos: u128 = 0;
    while !rest.is_empty() {
        let number_len = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .ok_or_else(|| format!("missing unit in duration {input:?}"))?;
        let (number, tail) = rest.split_at(number_len);
        let unit_len = tail
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(unit_len);

        let unit_nanos: u128 = match unit {
            "ns" => 1,
            "us" | "µs" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60 * 1_000_000_000,
            "h" => 3_600 * 1_000_000_000,
            "" => return Err(format!("missing unit in duration {input:?}")),
            other => return Err(format!("unknown unit {other:?} in duration {input:?}")),
        };
        total_nanos = total_nanos
            .checked_add(
                scale(number, unit_nanos).ok_or_else(|| format!("invalid duration {input:?}"))?,
            )
            .ok_or_else(|| format!("duration {input:?} out of range"))?;
        rest = tail;
    }

    let secs = u64::try_from(total_nanos / 1_000_000_000)
        .map_err(|_| format!("duration {input:?} out of range"))?;
    let nanos = u32::try_from(total_nanos % 1_000_000_000).expect("remainder is below one second");
    Ok(Duration::new(secs, nanos))
}

/// Multiplies a decimal number given as text by `unit_nanos`, truncating any
/// fraction below one nanosecond.
fn scale(number: &str, unit_nanos: u128) -> Option<u128> {
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let whole_value: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let mut nanos = whole_value.checked_mul(unit_nanos)?;

    let mut place = unit_nanos;
    for digit in fraction.chars() {
        let digit = u128::from(digit.to_digit(10)?);
        place /= 10;
        nanos = nanos.checked_add(digit * place)?;
    }
    Some(nanos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_durations() {
        let cases = [
            ("0", Duration::ZERO),
            ("0s", Duration::ZERO),
            ("10s", Duration::from_secs(10)),
            ("250ms", Duration::from_millis(250)),
            ("1m30s", Duration::from_secs(90)),
            ("1.5h", Duration::from_secs(5_400)),
            ("1h2m3s4ms5us6ns", Duration::new(3_723, 4_005_006)),
            (".5s", Duration::from_millis(500)),
            ("2µs", Duration::from_micros(2)),
        ];
        for (input, want) in cases {
            assert_eq!(parse_duration(input), Ok(want), "parse_duration({input:?})");
        }
    }

    #[test]
    fn rejects_invalid_durations() {
        for input in ["", "10", "s", "1.2.3s", "5d", "-1s", "1s2", "."] {
            assert!(
                parse_duration(input).is_err(),
                "parse_duration({input:?}) should fail"
            );
        }
    }
}
