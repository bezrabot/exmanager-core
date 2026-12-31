//! Russian dates and counts. Pure.

use exmanager_core::Millis;

const DAY: i64 = 86_400_000;
const MONTHS: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];
const WEEKDAYS: [&str; 7] = [
    "Понедельник",
    "Вторник",
    "Среда",
    "Четверг",
    "Пятница",
    "Суббота",
    "Воскресенье",
];

/// Days since 1970-01-01 in the person's own time.
fn day(at: Millis, offset_min: i32) -> i64 {
    at.saturating_add(Millis::from(offset_min) * 60_000)
        .div_euclid(DAY)
}

/// Month (from 0) and day of month of a day number.
fn month_day(days: i64) -> (usize, i64) {
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 2 } else { mp - 10 };
    (month as usize, doy - (153 * mp + 2) / 5 + 1)
}

pub(super) fn today(now: Millis, offset_min: i32) -> String {
    let days = day(now, offset_min);
    let (month, date) = month_day(days);
    let weekday = (days + 3).rem_euclid(7) as usize;
    format!("{}, {date} {}", WEEKDAYS[weekday], MONTHS[month])
}

/// How a due date reads today.
pub(super) fn due(at: Millis, now: Millis, offset_min: i32) -> String {
    let (then, today) = (day(at, offset_min), day(now, offset_min));
    match then - today {
        ..0 => "просрочено".into(),
        0 => "сегодня".into(),
        1 => "завтра".into(),
        left @ 2..7 => format!(
            "через {left} {}",
            plural(left as usize, "день", "дня", "дней")
        ),
        _ => {
            let (month, date) = month_day(then);
            format!("до {date} {}", MONTHS[month])
        }
    }
}

pub(super) fn plural<'a>(n: usize, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    match (n % 10, n % 100) {
        (1, h) if h != 11 => one,
        (2..=4, h) if !(12..=14).contains(&h) => few,
        _ => many,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-31 08:00 in Moscow.
    const NOW: Millis = 1_798_693_200_000;

    #[test]
    fn dates_read_as_a_person_says_them() {
        assert_eq!(today(NOW, 180), "Четверг, 31 декабря");
        assert_eq!(today(0, 0), "Четверг, 1 января");
        assert_eq!(due(NOW - DAY, NOW, 180), "просрочено");
        assert_eq!(due(NOW, NOW, 180), "сегодня");
        assert_eq!(due(NOW + DAY, NOW, 180), "завтра");
        assert_eq!(due(NOW + 3 * DAY, NOW, 180), "через 3 дня");
        assert_eq!(due(NOW + 10 * DAY, NOW, 180), "до 10 января");
    }

    #[test]
    fn counts_agree_with_the_word() {
        let word = |n| plural(n, "дело", "дела", "дел");
        assert_eq!(
            [1, 2, 5, 11, 12, 21, 24].map(word),
            ["дело", "дела", "дел", "дел", "дел", "дело", "дела"]
        );
    }
}
