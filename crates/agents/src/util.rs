//! Small helpers shared by the adapters.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

/// Modification time in seconds since the Unix epoch.
pub fn mtime(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_secs() as i64)
}

/// Opens a file to read, also one that Codex has compressed (`.zst`).
pub fn open(path: &Path) -> io::Result<Box<dyn BufRead>> {
    let file = File::open(path)?;
    Ok(if path.extension().is_some_and(|ext| ext == "zst") {
        Box::new(BufReader::new(zstd::Decoder::new(file)?))
    } else {
        Box::new(BufReader::with_capacity(1 << 18, file))
    })
}

/// A first prompt with images can be this long, on one line.
const LONGEST_LINE: u64 = 32 * 1024 * 1024;

/// The lines that start in the first `limit` bytes of a file. The last one is read to its
/// end, so that a prompt with an image in it is still a whole record.
pub fn head_lines(path: &Path, limit: u64) -> io::Result<Vec<String>> {
    let mut reader = open(path)?.take(limit + LONGEST_LINE);
    let mut lines = Vec::new();
    let mut read = 0;
    while read < limit {
        let mut line = Vec::new();
        let count = reader.read_until(b'\n', &mut line)?;
        if count == 0 {
            break;
        }
        read += count as u64;
        lines.push(String::from_utf8_lossy(&line).trim_end().to_owned());
    }
    Ok(lines)
}

/// Lines from the last `limit` bytes of a file. The first line may be cut off.
pub fn tail_lines(path: &Path, limit: u64) -> io::Result<Vec<String>> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(limit);
    file.seek(SeekFrom::Start(start))?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;
    let text = String::from_utf8_lossy(&buffer);
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    Ok(lines)
}

/// When the last of these records was written, by its own `timestamp`. The time of the file
/// does not tell: agents also write to it when a session is only opened.
pub fn last_time(lines: &[String], is_message: impl Fn(&str) -> bool) -> Option<i64> {
    lines
        .iter()
        .rev()
        .filter(|line| is_message(line))
        .find_map(|line| {
            let record: serde_json::Value = serde_json::from_str(line).ok()?;
            parse_timestamp(record.get("timestamp")?.as_str()?)
        })
}

/// Calls `f` for every line of a file that contains `needle`, so records of other kinds are
/// never parsed.
pub fn for_each_matching_line(
    path: &Path,
    needle: &str,
    mut f: impl FnMut(&str),
) -> io::Result<()> {
    let reader = BufReader::new(File::open(path)?);
    for line in reader.lines() {
        let line = line?;
        if line.contains(needle) {
            f(&line);
        }
    }
    Ok(())
}

/// Collapses whitespace and shortens text for use as a title.
pub fn title_from(text: &str) -> String {
    const MAX_CHARS: usize = 120;
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX_CHARS {
        collapsed
    } else {
        let mut short: String = collapsed.chars().take(MAX_CHARS - 1).collect();
        short.push('…');
        short
    }
}

/// Parses an RFC 3339 / ISO 8601 UTC-or-offset timestamp into seconds since the epoch.
/// Accepts `2026-12-21T14:20:46.530Z` and `2026-12-21 14:20:46.530468+00:00`.
pub fn parse_timestamp(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    // Offset: find the first '+' or '-' after the seconds, or 'Z'.
    let rest = &text[19..];
    let offset = match rest.find(['+', '-']) {
        Some(index) => {
            let sign = if rest.as_bytes()[index] == b'-' {
                -1
            } else {
                1
            };
            let offset = &rest[index + 1..];
            let hours = offset.get(0..2)?.parse::<i64>().ok()?;
            let minutes = offset
                .get(3..5)
                .and_then(|m| m.parse::<i64>().ok())
                .unwrap_or(0);
            sign * (hours * 3600 + minutes * 60)
        }
        None => 0,
    };
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// The same in milliseconds.
pub fn parse_timestamp_ms(text: &str) -> Option<i64> {
    let seconds = parse_timestamp(text)?;
    let mut millis = 0;
    let mut digits = text[19..].strip_prefix('.').unwrap_or("").bytes();
    for scale in [100, 10, 1] {
        match digits.next() {
            Some(digit) if digit.is_ascii_digit() => millis += i64::from(digit - b'0') * scale,
            _ => break,
        }
    }
    Some(seconds * 1000 + millis)
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Converts a `file://` URL into a path, decoding percent escapes.
pub fn path_from_file_url(url: &str) -> Option<PathBuf> {
    let path = url.strip_prefix("file://")?;
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Some(byte) = path
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            decoded.push(byte);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    Some(PathBuf::from(
        String::from_utf8_lossy(&decoded).into_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_last_line_of_the_head_to_its_end() {
        let path = std::env::temp_dir().join(format!("mansio-head-{}", std::process::id()));
        let long = "x".repeat(300);
        std::fs::write(&path, format!("one\n{long}\nthree\n")).unwrap();
        assert_eq!(head_lines(&path, 100).unwrap(), ["one", long.as_str()]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn timestamps() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_timestamp("2026-12-21T14:20:46.530Z"),
            Some(1_797_862_846)
        );
        assert_eq!(
            parse_timestamp("2026-12-21 14:20:46.530468+00:00"),
            Some(1_797_862_846)
        );
        assert_eq!(
            parse_timestamp("2026-12-21T22:20:46+08:00"),
            Some(1_797_862_846)
        );
        assert_eq!(parse_timestamp("nope"), None);
    }

    #[test]
    fn file_urls() {
        assert_eq!(
            path_from_file_url("file:///Users/a/My%20Project"),
            Some(PathBuf::from("/Users/a/My Project"))
        );
        assert_eq!(path_from_file_url("file:///"), Some(PathBuf::from("/")));
        assert_eq!(path_from_file_url("/x"), None);
    }

    #[test]
    fn titles() {
        assert_eq!(title_from("  hello\n  world "), "hello world");
        assert_eq!(title_from(&"a".repeat(200)).chars().count(), 120);
    }
}
