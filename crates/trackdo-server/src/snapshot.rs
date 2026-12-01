//! Full state rebuilt from the op log (`GET /snapshot`).

use std::collections::BTreeMap;

use trackdo_core::folder::Folder;
use trackdo_core::occurrence::Occurrence;
use trackdo_core::op::{LogId, Op, OpTarget, Seq};
use trackdo_core::replica::Snapshot;
use trackdo_core::tag::Tag;
use trackdo_core::task::Task;
use trackdo_core::time_entry::TimeEntry;

/// Applies `log`, the ops of the log `log_id` in sequence order, to empty
/// state. Tasks, time entries, tags and folders come out ordered by id,
/// occurrences by task and date.
pub fn replay(log_id: LogId, log: &[(Seq, Op)]) -> Snapshot {
    let mut tasks = BTreeMap::new();
    let mut entries = BTreeMap::new();
    let mut tags = BTreeMap::new();
    let mut folders = BTreeMap::new();
    let mut occurrences = BTreeMap::new();
    for (_, op) in log {
        match &op.target {
            OpTarget::Task { task_id, change } => {
                let task = tasks
                    .remove(task_id)
                    .unwrap_or_else(|| Task::empty(*task_id));
                tasks.insert(*task_id, task.apply(change, op.hlc));
            }
            // The first op of an entry fixes its task; the store rejects
            // later ops naming another one.
            OpTarget::TimeEntry {
                entry_id,
                task_id,
                change,
            } => {
                let entry = entries
                    .remove(entry_id)
                    .unwrap_or_else(|| TimeEntry::empty(*entry_id, *task_id));
                entries.insert(*entry_id, entry.apply(change, op.hlc));
            }
            OpTarget::Tag { tag_id, change } => {
                let tag = tags.remove(tag_id).unwrap_or_else(|| Tag::empty(*tag_id));
                tags.insert(*tag_id, tag.apply(change, op.hlc));
            }
            OpTarget::Folder { folder_id, change } => {
                let folder = folders
                    .remove(folder_id)
                    .unwrap_or_else(|| Folder::empty(*folder_id));
                folders.insert(*folder_id, folder.apply(change, op.hlc));
            }
            OpTarget::Occurrence {
                task_id,
                date,
                change,
            } => {
                let key = (*task_id, *date);
                let occurrence = occurrences
                    .remove(&key)
                    .unwrap_or_else(|| Occurrence::empty(*task_id, *date));
                occurrences.insert(key, occurrence.apply(change, op.hlc));
            }
        }
    }
    Snapshot {
        log_id,
        tasks: tasks.into_values().collect(),
        time_entries: entries.into_values().collect(),
        tags: tags.into_values().collect(),
        folders: folders.into_values().collect(),
        occurrences: occurrences.into_values().collect(),
        seq: log.last().map(|(seq, _)| *seq),
    }
}

#[cfg(test)]
mod tests {
    use trackdo_core::date::Date;
    use trackdo_core::folder::{Folder, FolderChange, FolderId, FolderName};
    use trackdo_core::hlc::{DeviceId, Hlc};
    use trackdo_core::occurrence::{Occurrence, OccurrenceChange, Outcome, Resolution};
    use trackdo_core::op::{LogId, Op, OpId, Seq};
    use trackdo_core::replica::Snapshot;
    use trackdo_core::tag::{Tag, TagChange, TagId, TagName};
    use trackdo_core::task::{Task, TaskChange, TaskId, TaskStatus};
    use trackdo_core::time_entry::{TimeEntry, TimeEntryChange, TimeEntryId, Timestamp};
    use trackdo_core::title::Title;

    use super::replay as replay_in;

    const LOG: LogId = LogId(0x10);

    fn replay(log: &[(Seq, Op)]) -> Snapshot {
        replay_in(LOG, log)
    }

    const TASK: TaskId = TaskId(7);
    const ENTRY: TimeEntryId = TimeEntryId(0xe);

    fn at(wall: u64) -> Hlc {
        Hlc::new(wall, 0, DeviceId(9))
    }

    fn title(s: &str) -> TaskChange {
        TaskChange::Title(Title::new(s).unwrap())
    }

    fn task_op(seq: u64, wall: u64, change: TaskChange) -> (Seq, Op) {
        (Seq(seq), Op::task(OpId(seq.into()), TASK, at(wall), change))
    }

    fn entry_op(seq: u64, wall: u64, change: TimeEntryChange) -> (Seq, Op) {
        let op = Op::time_entry(OpId(seq.into()), ENTRY, TASK, at(wall), change);
        (Seq(seq), op)
    }

    #[test]
    fn empty_log_gives_empty_snapshot() {
        assert_eq!(
            replay(&[]),
            Snapshot {
                log_id: LOG,
                tasks: Vec::new(),
                time_entries: Vec::new(),
                tags: Vec::new(),
                folders: Vec::new(),
                occurrences: Vec::new(),
                seq: None,
            }
        );
    }

    #[test]
    fn names_the_log() {
        let log = [task_op(1, 10, title("a"))];

        assert_eq!(replay_in(LogId(7), &log).log_id, LogId(7));
    }

    #[test]
    fn snapshot_is_as_of_the_last_seq() {
        let log = [
            task_op(3, 10, title("a")),
            task_op(8, 20, TaskChange::Deleted(false)),
        ];

        assert_eq!(replay(&log).seq, Some(Seq(8)));
    }

    #[test]
    fn applies_task_writes() {
        let log = [
            task_op(1, 10, title("a")),
            task_op(2, 20, TaskChange::Status(TaskStatus::Done)),
        ];

        let expected = Task::empty(TASK)
            .apply(&title("a"), at(10))
            .apply(&TaskChange::Status(TaskStatus::Done), at(20));
        assert_eq!(replay(&log).tasks, [expected]);
    }

    #[test]
    fn later_seq_with_older_clock_loses() {
        let log = [task_op(1, 20, title("new")), task_op(2, 10, title("old"))];

        let snapshot = replay(&log);

        assert_eq!(snapshot.tasks[0].title().unwrap().as_str(), "new");
    }

    #[test]
    fn applies_time_entry_writes() {
        let started = TimeEntryChange::StartedAt(Timestamp(5));
        let running = TimeEntryChange::StoppedAt(None);
        let log = [
            entry_op(1, 10, started.clone()),
            entry_op(2, 10, running.clone()),
        ];

        let expected = TimeEntry::empty(ENTRY, TASK)
            .apply(&started, at(10))
            .apply(&running, at(10));
        let snapshot = replay(&log);
        assert_eq!(snapshot.time_entries, [expected]);
        assert!(snapshot.tasks.is_empty());
    }

    #[test]
    fn orders_entities_by_id() {
        let log = [
            (Seq(1), Op::task(OpId(1), TaskId(2), at(1), title("b"))),
            (Seq(2), Op::task(OpId(2), TaskId(1), at(1), title("a"))),
        ];

        let ids: Vec<TaskId> = replay(&log).tasks.iter().map(Task::id).collect();

        assert_eq!(ids, [TaskId(1), TaskId(2)]);
    }

    fn tag_name(s: &str) -> TagChange {
        TagChange::Name(TagName::new(s).unwrap())
    }

    #[test]
    fn applies_tag_writes_in_id_order() {
        let log = [
            (Seq(1), Op::tag(OpId(1), TagId(2), at(10), tag_name("b"))),
            (Seq(2), Op::tag(OpId(2), TagId(1), at(10), tag_name("a"))),
            (
                Seq(3),
                Op::tag(OpId(3), TagId(2), at(20), TagChange::Deleted(true)),
            ),
        ];

        let snapshot = replay(&log);

        let expected = [
            Tag::empty(TagId(1)).apply(&tag_name("a"), at(10)),
            Tag::empty(TagId(2))
                .apply(&tag_name("b"), at(10))
                .apply(&TagChange::Deleted(true), at(20)),
        ];
        assert_eq!(snapshot.tags, expected);
        assert!(snapshot.tasks.is_empty());
    }

    fn folder_name(s: &str) -> FolderChange {
        FolderChange::Name(FolderName::new(s).unwrap())
    }

    #[test]
    fn applies_folder_writes_in_id_order() {
        let log = [
            (
                Seq(1),
                Op::folder(OpId(1), FolderId(2), at(10), folder_name("b")),
            ),
            (
                Seq(2),
                Op::folder(OpId(2), FolderId(1), at(10), folder_name("a")),
            ),
            (
                Seq(3),
                Op::folder(OpId(3), FolderId(2), at(20), FolderChange::Deleted(true)),
            ),
        ];

        let snapshot = replay(&log);

        let expected = [
            Folder::empty(FolderId(1)).apply(&folder_name("a"), at(10)),
            Folder::empty(FolderId(2))
                .apply(&folder_name("b"), at(10))
                .apply(&FolderChange::Deleted(true), at(20)),
        ];
        assert_eq!(snapshot.folders, expected);
        assert!(snapshot.tags.is_empty());
    }

    fn resolved(outcome: Outcome) -> OccurrenceChange {
        OccurrenceChange::Resolution(Resolution {
            outcome,
            at: Timestamp(5),
        })
    }

    fn occurrence_op(seq: u64, task: u128, day: u8, wall: u64, outcome: Outcome) -> (Seq, Op) {
        let date = Date::new(2026, 11, day).unwrap();
        let op = Op::occurrence(
            OpId(seq.into()),
            TaskId(task),
            date,
            at(wall),
            resolved(outcome),
        );
        (Seq(seq), op)
    }

    #[test]
    fn applies_occurrence_writes_in_task_and_date_order() {
        let log = [
            occurrence_op(1, 2, 2, 10, Outcome::Done),
            occurrence_op(2, 1, 9, 10, Outcome::Done),
            occurrence_op(3, 1, 2, 20, Outcome::Skipped),
            occurrence_op(4, 1, 2, 10, Outcome::Done),
        ];

        let snapshot = replay(&log);

        let occurrence = |task, day, wall, outcome| {
            Occurrence::empty(TaskId(task), Date::new(2026, 11, day).unwrap())
                .apply(&resolved(outcome), at(wall))
        };
        let expected = [
            occurrence(1, 2, 20, Outcome::Skipped),
            occurrence(1, 9, 10, Outcome::Done),
            occurrence(2, 2, 10, Outcome::Done),
        ];
        assert_eq!(snapshot.occurrences, expected);
        assert!(snapshot.tasks.is_empty());
    }
}
