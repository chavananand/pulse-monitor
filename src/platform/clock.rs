//! Local time and date, formatted the way the user's Windows region settings do
//! (12/24-hour clock, day and month names, order).

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::core::{PCWSTR, w};

/// Time without seconds, e.g. "21:48" or "9:48 PM".
pub fn time_text(now: &SYSTEMTIME) -> String {
    let mut buf = [0u16; 64];
    let len = unsafe {
        GetTimeFormatEx(
            PCWSTR::null(),
            TIME_NOSECONDS,
            Some(now),
            PCWSTR::null(),
            Some(&mut buf),
        )
    };
    from_wide(&buf, len)
}

/// Short weekday, day and month, e.g. "Tue 15 Dec" (names in the user's language).
pub fn date_text(now: &SYSTEMTIME) -> String {
    let mut buf = [0u16; 64];
    let len = unsafe {
        GetDateFormatEx(
            PCWSTR::null(),
            ENUM_DATE_FORMATS_FLAGS(0),
            Some(now),
            w!("ddd d MMM"),
            Some(&mut buf),
            PCWSTR::null(),
        )
    };
    from_wide(&buf, len)
}

pub fn now() -> SYSTEMTIME {
    unsafe { GetLocalTime() }
}

/// Milliseconds until the next minute starts, so the clock can tick exactly on time.
pub fn ms_until_next_minute(now: &SYSTEMTIME) -> u32 {
    let into_minute = now.wSecond as u32 * 1000 + now.wMilliseconds as u32;
    60_000u32.saturating_sub(into_minute).max(1) + 30 // land just after the boundary
}

/// Length from the formatting APIs includes the terminating NUL; 0 means failure.
fn from_wide(buf: &[u16], len: i32) -> String {
    let len = (len.max(1) as usize - 1).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u16, minute: u16, second: u16, ms: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDayOfWeek: 2,
            wDay: 15,
            wHour: hour,
            wMinute: minute,
            wSecond: second,
            wMilliseconds: ms,
        }
    }

    #[test]
    fn next_minute_delay_lands_just_after_the_boundary() {
        assert_eq!(ms_until_next_minute(&at(21, 48, 0, 0)), 60_030);
        assert_eq!(ms_until_next_minute(&at(21, 48, 59, 900)), 130);
        assert_eq!(ms_until_next_minute(&at(21, 48, 30, 0)), 30_030);
    }

    #[test]
    fn formats_time_and_date_without_failing() {
        let t = at(21, 48, 5, 0);
        let time = time_text(&t);
        assert!(time.contains("48"), "time text {time:?}");
        assert!(!time.contains("05"), "no seconds: {time:?}");
        let date = date_text(&t);
        assert!(date.contains("15"), "date text {date:?}");
    }
}
