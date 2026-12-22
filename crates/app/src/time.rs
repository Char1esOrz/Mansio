//! Localized time formatting.

use gpui_kit::App;

use crate::l10n::t;
use crate::workspace::now_secs;

/// Local wall-clock fields for a Unix timestamp.
struct Local {
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
}

fn local(timestamp: i64) -> Local {
    let time = timestamp as libc::time_t;
    // SAFETY: `localtime_r` writes into the zeroed `tm` we own and reads `time` only.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&time, &mut tm) };
    Local {
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
    }
}

/// "just now", "5 minutes ago", … then a date.
pub fn relative(timestamp: i64, cx: &App) -> String {
    let elapsed = (now_secs() - timestamp).max(0);
    match elapsed {
        0..60 => t!(cx, "time-just-now"),
        60..3600 => t!(cx, "time-minutes-ago", count = elapsed / 60),
        3600..86_400 => t!(cx, "time-hours-ago", count = elapsed / 3600),
        86_400..604_800 => t!(cx, "time-days-ago", count = elapsed / 86_400),
        _ => date(timestamp),
    }
}

/// The same where there is little room: "5m", "3h", "2d", then the day or the month.
pub fn short(timestamp: i64, cx: &App) -> String {
    let elapsed = (now_secs() - timestamp).max(0);
    match elapsed {
        0..60 => t!(cx, "time-short-now"),
        60..3600 => t!(cx, "time-short-minutes", count = elapsed / 60),
        3600..86_400 => t!(cx, "time-short-hours", count = elapsed / 3600),
        86_400..604_800 => t!(cx, "time-short-days", count = elapsed / 86_400),
        _ => {
            let (then, now) = (local(timestamp), local(now_secs()));
            if then.year == now.year {
                format!("{:02}-{:02}", then.month, then.day)
            } else {
                format!("{}-{:02}", then.year, then.month)
            }
        }
    }
}

/// "just now", "5 minutes ago", … in days however long ago it is.
pub fn ago(timestamp: i64, cx: &App) -> String {
    let days = (now_secs() - timestamp) / 86_400;
    if days < 7 {
        relative(timestamp, cx)
    } else {
        t!(cx, "time-days-ago", count = days)
    }
}

/// `YYYY-MM-DD HH:MM`.
pub fn full(timestamp: i64) -> String {
    format!("{} {}", date(timestamp), hour_label(timestamp))
}

/// `HH:MM` today, else `MM-DD HH:MM`, else `YYYY-MM-DD`.
pub fn clock(timestamp: i64, _cx: &App) -> String {
    let then = local(timestamp);
    let now = local(now_secs());
    if (then.year, then.month, then.day) == (now.year, now.month, now.day) {
        format!("{:02}:{:02}", then.hour, then.minute)
    } else if then.year == now.year {
        format!(
            "{:02}-{:02} {:02}:{:02}",
            then.month, then.day, then.hour, then.minute
        )
    } else {
        date(timestamp)
    }
}

fn date(timestamp: i64) -> String {
    let then = local(timestamp);
    format!("{}-{:02}-{:02}", then.year, then.month, then.day)
}

/// The local calendar day of a timestamp, counted in days from 1970-01-01.
pub fn local_day(timestamp: i64) -> i64 {
    let then = local(timestamp);
    days_from_civil(then.year, then.month, then.day)
}

/// When the local hour of a timestamp began.
pub fn hour_start(timestamp: i64) -> i64 {
    let then = local(timestamp);
    timestamp - i64::from(then.minute * 60 + then.second)
}

/// When the local day of a timestamp began.
pub fn day_start(timestamp: i64) -> i64 {
    hour_start(timestamp) - i64::from(local(timestamp).hour) * 3600
}

/// `HH:MM`, whatever the day.
pub fn hour_label(timestamp: i64) -> String {
    let then = local(timestamp);
    format!("{:02}:{:02}", then.hour, then.minute)
}

/// The year, month and day of a day from [`local_day`].
pub fn civil(day: i64) -> (i32, u32, u32) {
    // Howard Hinnant's `civil_from_days`.
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = (yoe + era * 400 + i64::from(m <= 2)) as i32;
    (y, m, d)
}

/// A local time on a day from [`local_day`]. One that the change to summer time leaves out
/// is an hour later.
pub fn at(day: i64, hour: u32, minute: u32) -> i64 {
    let (year, month, day) = civil(day);
    // SAFETY: all zeroes are a valid `tm`, which `mktime` reads and puts in order.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = month as i32 - 1;
    tm.tm_mday = day as i32;
    tm.tm_hour = hour as i32;
    tm.tm_min = minute as i32;
    // Whether summer time is in use then is for the system to find out.
    tm.tm_isdst = -1;
    unsafe { libc::mktime(&mut tm) }
}

/// Monday is 0.
pub fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod day_tests {
    use super::*;

    #[test]
    fn counts_days_both_ways() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil(0), (1970, 1, 1));
        let day = days_from_civil(2026, 12, 21);
        assert_eq!(civil(day), (2026, 12, 21));
        assert_eq!(weekday(day), 0); // a Monday
        assert_eq!(civil(days_from_civil(2024, 2, 29) + 1), (2024, 3, 1));
    }
}
