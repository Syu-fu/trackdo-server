//! Tasks as an iCalendar feed (`GET /calendar.ics`, RFC 5545).
//!
//! Calendar apps show events, not to-dos, so each dated task is an event: a
//! timed one at its schedule, lasting its estimate, or else an all-day one
//! on its due date. A recurring task repeats from its due date, so the
//! calendar shows the occurrences to come.

use std::collections::BTreeMap;

use trackdo_core::date::Date;
use trackdo_core::hierarchy::Hierarchy;
use trackdo_core::recurrence::Recurrence;
use trackdo_core::task::{Task, TaskStatus};
use trackdo_core::time_entry::Timestamp;
use uuid::Uuid;

/// How long a scheduled task without an estimate is shown.
const DEFAULT_MINUTES: u32 = 30;
/// RFC 5545 folds content lines longer than this many octets.
const MAX_LINE_OCTETS: usize = 75;
const DONE_MARK: &str = "\u{2713} ";

/// Renders the tasks with a date as events, stamped `now`. Deleted tasks,
/// and tasks below a deleted one, are left out.
pub fn render(tasks: &[Task], now: Timestamp) -> String {
    let by_id: BTreeMap<_, _> = tasks.iter().map(|task| (task.id(), task.clone())).collect();
    let hierarchy = Hierarchy::derive(&by_id);
    let mut lines = vec![
        "BEGIN:VCALENDAR".to_owned(),
        "VERSION:2.0".to_owned(),
        "PRODID:-//trackdo//trackdo-server//EN".to_owned(),
        "CALSCALE:GREGORIAN".to_owned(),
        "X-WR-CALNAME:trackdo".to_owned(),
    ];
    for task in by_id.values() {
        if !hierarchy.is_deleted(task.id()) {
            lines.extend(event(task, now).into_iter().flatten());
        }
    }
    lines.push("END:VCALENDAR".to_owned());
    lines.iter().map(|line| fold(line)).collect()
}

/// The lines of the task's event, or `None` when it has no date.
fn event(task: &Task, now: Timestamp) -> Option<Vec<String>> {
    let when = match (task.recurrence(), task.due(), task.scheduled_at()) {
        (Some(recurrence), Some(due), _) => vec![
            format!("DTSTART;VALUE=DATE:{}", date_value(due)),
            format!("RRULE:{}", remaining_rule(recurrence, due)),
        ],
        (_, _, Some(scheduled)) => {
            let minutes = task.estimate().map_or(DEFAULT_MINUTES, |e| e.minutes());
            vec![
                format!("DTSTART:{}", utc_value(scheduled)),
                format!("DURATION:PT{minutes}M"),
            ]
        }
        (_, Some(due), None) => vec![format!("DTSTART;VALUE=DATE:{}", date_value(due))],
        (_, None, None) => return None,
    };
    let mark = match task.status() {
        TaskStatus::Done => DONE_MARK,
        TaskStatus::Todo => "",
    };
    let title = task.title().map_or("", |title| title.as_str());
    let mut lines = vec![
        "BEGIN:VEVENT".to_owned(),
        format!("UID:{}@trackdo", Uuid::from_u128(task.id().0)),
        format!("DTSTAMP:{}", utc_value(now)),
        format!("SUMMARY:{mark}{}", escape(title)),
    ];
    lines.extend(when);
    if let Some(note) = task.note() {
        lines.push(format!("DESCRIPTION:{}", escape(note.as_str())));
    }
    lines.push("TRANSP:TRANSPARENT".to_owned());
    lines.push("END:VEVENT".to_owned());
    Some(lines)
}

/// The rule repeating from `due`. RFC 5545 counts `COUNT` from the first
/// event, so it becomes the number of occurrences from `due` on.
fn remaining_rule(recurrence: &Recurrence, due: Date) -> String {
    let rule = recurrence.rule();
    rule.to_string()
        .split(';')
        .map(|part| {
            if part.starts_with("COUNT=") {
                let later = rule
                    .occurrences(recurrence.start())
                    .filter(|&date| date > due)
                    .count();
                format!("COUNT={}", later + 1)
            } else {
                part.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// `YYYYMMDD`.
fn date_value(date: Date) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

/// `YYYYMMDDTHHMMSSZ`, in UTC.
fn utc_value(Timestamp(ms): Timestamp) -> String {
    let seconds = ms / 1000;
    let (year, month, day) = civil_from_days(seconds / 86_400);
    let time = seconds % 86_400;
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        time / 3600,
        time % 3600 / 60,
        time % 60
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01, after Howard
/// Hinnant's `civil_from_days`.
const fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// A TEXT value: backslashes, `;`, `,` and line breaks escaped.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace('\n', "\\n")
}

/// The line with its end, folded so no physical line exceeds
/// [`MAX_LINE_OCTETS`], never inside a character.
fn fold(line: &str) -> String {
    let mut folded = String::with_capacity(line.len() + 2);
    let mut octets = 0;
    for c in line.chars() {
        if octets + c.len_utf8() > MAX_LINE_OCTETS {
            folded.push_str("\r\n ");
            octets = 1;
        }
        folded.push(c);
        octets += c.len_utf8();
    }
    folded.push_str("\r\n");
    folded
}

#[cfg(test)]
mod tests {
    use trackdo_core::date::Date;
    use trackdo_core::estimate::Estimate;
    use trackdo_core::hlc::{DeviceId, Hlc};
    use trackdo_core::note::Note;
    use trackdo_core::recurrence::{Recurrence, RecurrenceBasis};
    use trackdo_core::rrule::RRule;
    use trackdo_core::task::{Task, TaskChange, TaskId, TaskStatus};
    use trackdo_core::time_entry::Timestamp;
    use trackdo_core::title::Title;

    use super::render;

    /// 2024-10-27T03:33:20Z.
    const NOW: Timestamp = Timestamp(1_730_000_000_000);
    const TASK: TaskId = TaskId(0x0192_8f3a_0000_7000_8000_0000_0000_0001);
    const UID: &str = "UID:01928f3a-0000-7000-8000-000000000001@trackdo";

    fn task(id: TaskId, changes: &[TaskChange]) -> Task {
        changes
            .iter()
            .zip(1..)
            .fold(Task::empty(id), |task, (change, wall)| {
                task.apply(change, Hlc::new(wall, 0, DeviceId(9)))
            })
    }

    fn title(s: &str) -> TaskChange {
        TaskChange::Title(Title::new(s).unwrap())
    }

    fn due(year: u16, month: u8, day: u8) -> TaskChange {
        TaskChange::Due(Some(Date::new(year, month, day).unwrap()))
    }

    fn repeating(rule: &str, start: Date) -> TaskChange {
        let recurrence = Recurrence::new(RRule::parse(rule).unwrap(), start, RecurrenceBasis::Due);
        TaskChange::Recurrence(Some(recurrence.unwrap()))
    }

    /// The content lines, unfolded, without the line ends.
    fn lines(ics: &str) -> Vec<String> {
        assert!(ics.ends_with("\r\n"), "{ics:?}");
        ics.replace("\r\n ", "")
            .trim_end_matches("\r\n")
            .split("\r\n")
            .map(str::to_owned)
            .collect()
    }

    /// The lines of each event, between `BEGIN:VEVENT` and `END:VEVENT`.
    fn events(ics: &str) -> Vec<Vec<String>> {
        let lines = lines(ics);
        let mut events = Vec::new();
        let mut current = None;
        for line in lines {
            match line.as_str() {
                "BEGIN:VEVENT" => current = Some(Vec::new()),
                "END:VEVENT" => events.extend(current.take()),
                _ => {
                    if let Some(event) = current.as_mut() {
                        event.push(line);
                    }
                }
            }
        }
        events
    }

    #[test]
    fn wraps_events_in_a_calendar() {
        let ics = render(&[], NOW);

        assert_eq!(
            lines(&ics),
            [
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                "PRODID:-//trackdo//trackdo-server//EN",
                "CALSCALE:GREGORIAN",
                "X-WR-CALNAME:trackdo",
                "END:VCALENDAR",
            ]
        );
    }

    #[test]
    fn shows_a_due_date_as_an_all_day_event() {
        let tasks = [task(TASK, &[title("buy milk"), due(2026, 11, 2)])];

        assert_eq!(
            events(&render(&tasks, NOW)),
            [[
                UID,
                "DTSTAMP:20241027T033320Z",
                "SUMMARY:buy milk",
                "DTSTART;VALUE=DATE:20261102",
                "TRANSP:TRANSPARENT",
            ]]
        );
    }

    #[test]
    fn shows_a_schedule_as_a_timed_event_lasting_the_estimate() {
        let tasks = [task(
            TASK,
            &[
                title("call"),
                due(2026, 11, 2),
                TaskChange::ScheduledAt(Some(Timestamp(1_730_100_000_000))),
                TaskChange::Estimate(Some(Estimate::from_minutes(90).unwrap())),
            ],
        )];

        let events = events(&render(&tasks, NOW));

        assert_eq!(
            events[0][3..5],
            ["DTSTART:20241028T072000Z", "DURATION:PT90M"]
        );
    }

    #[test]
    fn gives_a_schedule_without_estimate_half_an_hour() {
        let tasks = [task(
            TASK,
            &[TaskChange::ScheduledAt(Some(Timestamp(1_730_100_000_000)))],
        )];

        let events = events(&render(&tasks, NOW));

        assert_eq!(
            events[0][3..5],
            ["DTSTART:20241028T072000Z", "DURATION:PT30M"]
        );
    }

    #[test]
    fn repeats_a_recurring_task_from_its_due_date() {
        let start = Date::new(2026, 11, 2).unwrap();
        let tasks = [task(
            TASK,
            &[
                repeating("FREQ=WEEKLY;BYDAY=MO,TH", start),
                due(2026, 11, 5),
                TaskChange::ScheduledAt(Some(Timestamp(1_730_100_000_000))),
            ],
        )];

        let events = events(&render(&tasks, NOW));

        assert_eq!(
            events[0][3..5],
            [
                "DTSTART;VALUE=DATE:20261105",
                "RRULE:FREQ=WEEKLY;BYDAY=MO,TH"
            ]
        );
    }

    #[test]
    fn counts_only_the_occurrences_left() {
        let start = Date::new(2026, 11, 2).unwrap();
        let tasks = [task(
            TASK,
            &[repeating("FREQ=DAILY;COUNT=5", start), due(2026, 11, 4)],
        )];

        let events = events(&render(&tasks, NOW));

        assert_eq!(events[0][4], "RRULE:FREQ=DAILY;COUNT=3");
    }

    #[test]
    fn marks_done_tasks() {
        let tasks = [task(
            TASK,
            &[
                title("buy milk"),
                due(2026, 11, 2),
                TaskChange::Status(TaskStatus::Done),
            ],
        )];

        assert_eq!(events(&render(&tasks, NOW))[0][2], "SUMMARY:✓ buy milk");
    }

    #[test]
    fn leaves_out_undated_and_deleted_tasks() {
        let parent = TaskId(1);
        let tasks = [
            task(parent, &[due(2026, 11, 2), TaskChange::Deleted(true)]),
            task(
                TaskId(2),
                &[TaskChange::Parent(Some(parent)), due(2026, 11, 2)],
            ),
            task(TaskId(3), &[title("someday")]),
        ];

        assert!(events(&render(&tasks, NOW)).is_empty());
    }

    #[test]
    fn escapes_text_and_describes_the_note() {
        let tasks = [task(
            TASK,
            &[
                title("a, b; c\\d"),
                TaskChange::Note(Note::new("line 1\nline 2").unwrap()),
                due(2026, 11, 2),
            ],
        )];

        let events = events(&render(&tasks, NOW));

        assert_eq!(events[0][2], "SUMMARY:a\\, b\\; c\\\\d");
        assert!(events[0].contains(&"DESCRIPTION:line 1\\nline 2".to_owned()));
    }

    #[test]
    fn folds_long_lines_between_characters() {
        let long = "あ".repeat(40);
        let tasks = [task(TASK, &[title(&long), due(2026, 11, 2)])];

        let ics = render(&tasks, NOW);

        for line in ics.split("\r\n") {
            assert!(line.len() <= 75, "{line:?}");
        }
        assert_eq!(events(&ics)[0][2], format!("SUMMARY:{long}"));
    }
}
