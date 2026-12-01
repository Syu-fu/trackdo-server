use proptest::prelude::*;
use trackdo_core::date::Date;
use trackdo_core::estimate::{Estimate, MAX_ESTIMATE_MINUTES};
use trackdo_core::folder::{FolderChange, FolderId, FolderName};
use trackdo_core::hlc::{DeviceId, Hlc};
use trackdo_core::note::Note;
use trackdo_core::occurrence::{OccurrenceChange, Outcome, Resolution};
use trackdo_core::op::{Op, OpId, Seq};
use trackdo_core::position::Position;
use trackdo_core::recurrence::{Recurrence, RecurrenceBasis};
use trackdo_core::rrule::RRule;
use trackdo_core::tag::{TagChange, TagColor, TagId, TagName};
use trackdo_core::task::{TaskChange, TaskId, TaskPriority, TaskStatus};
use trackdo_core::time_entry::{TimeEntryChange, TimeEntryId, Timestamp};
use trackdo_core::title::Title;

use super::{Store, StoreError, UserId};

const USER: UserId = UserId::DEFAULT;
const OTHER: UserId = UserId(2);

fn task_op(id: u128, change: TaskChange) -> Op {
    Op::task(OpId(id), TaskId(7), Hlc::new(1_000, 0, DeviceId(9)), change)
}

fn rename(id: u128, title: &str) -> Op {
    task_op(id, TaskChange::Title(Title::new(title).unwrap()))
}

fn seqs(stored: &[(Seq, Op)]) -> Vec<u64> {
    stored.iter().map(|(Seq(seq), _)| *seq).collect()
}

fn ops(stored: Vec<(Seq, Op)>) -> Vec<Op> {
    stored.into_iter().map(|(_, op)| op).collect()
}

async fn all(store: &Store, user: UserId) -> Vec<(Seq, Op)> {
    store.ops_after(user, None, u32::MAX).await.unwrap()
}

async fn add_user(store: &Store, user: UserId) {
    sqlx::query("INSERT INTO users (id) VALUES (?)")
        .bind(user.0)
        .execute(&store.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn new_log_is_empty() {
    let store = Store::in_memory().await.unwrap();

    assert!(all(&store, USER).await.is_empty());
}

#[tokio::test]
async fn assigns_increasing_seqs_in_arrival_order() {
    let store = Store::in_memory().await.unwrap();
    let first = [rename(1, "a"), rename(2, "b")];
    let second = [rename(3, "c")];

    store.append(USER, &first).await.unwrap();
    store.append(USER, &second).await.unwrap();

    let stored = all(&store, USER).await;
    assert_eq!(seqs(&stored), [1, 2, 3]);
    assert_eq!(ops(stored), [first.as_slice(), &second].concat());
}

#[tokio::test]
async fn acknowledges_every_op_including_retransmissions() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[rename(1, "a")]).await.unwrap();

    let accepted = store
        .append(USER, &[rename(1, "a"), rename(2, "b")])
        .await
        .unwrap();

    assert_eq!(accepted, [OpId(1), OpId(2)]);
}

#[tokio::test]
async fn stores_retransmitted_ops_once() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[rename(1, "a")]).await.unwrap();

    store
        .append(USER, &[rename(1, "a"), rename(2, "b"), rename(2, "b")])
        .await
        .unwrap();

    assert_eq!(seqs(&all(&store, USER).await), [1, 2]);
}

#[tokio::test]
async fn keeps_the_first_copy_of_an_op_id() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[rename(1, "first")]).await.unwrap();

    store.append(USER, &[rename(1, "second")]).await.unwrap();

    assert_eq!(ops(all(&store, USER).await), [rename(1, "first")]);
}

#[tokio::test]
async fn empty_batch_changes_nothing() {
    let store = Store::in_memory().await.unwrap();

    assert!(store.append(USER, &[]).await.unwrap().is_empty());
    assert!(all(&store, USER).await.is_empty());
}

#[tokio::test]
async fn reads_after_a_position_up_to_a_limit() {
    let store = Store::in_memory().await.unwrap();
    let batch: Vec<Op> = (1..=5).map(|id| rename(id, "x")).collect();
    store.append(USER, &batch).await.unwrap();

    let page = store.ops_after(USER, Some(Seq(2)), 2).await.unwrap();

    assert_eq!(seqs(&page), [3, 4]);
    assert_eq!(ops(page), batch[2..4]);
}

#[tokio::test]
async fn reads_nothing_past_the_end() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[rename(1, "a")]).await.unwrap();

    assert!(
        store
            .ops_after(USER, Some(Seq(1)), 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn users_have_separate_logs() {
    let store = Store::in_memory().await.unwrap();
    add_user(&store, OTHER).await;
    store.append(USER, &[rename(1, "a")]).await.unwrap();

    store
        .append(OTHER, &[rename(1, "a"), rename(2, "b")])
        .await
        .unwrap();

    assert_eq!(seqs(&all(&store, USER).await), [1]);
    assert_eq!(seqs(&all(&store, OTHER).await), [1, 2]);
}

#[tokio::test]
async fn rejects_unknown_user() {
    let store = Store::in_memory().await.unwrap();

    assert!(store.append(OTHER, &[rename(1, "a")]).await.is_err());
}

#[tokio::test]
async fn head_is_the_newest_seq_of_the_user() {
    let store = Store::in_memory().await.unwrap();
    add_user(&store, OTHER).await;
    assert_eq!(store.head(USER).await.unwrap(), None);

    store
        .append(USER, &[rename(1, "a"), rename(2, "b")])
        .await
        .unwrap();

    assert_eq!(store.head(USER).await.unwrap(), Some(Seq(2)));
    assert_eq!(store.head(OTHER).await.unwrap(), None);
}

const ENTRY: TimeEntryId = TimeEntryId(0xe);

fn entry_op(id: u128, task: u128) -> Op {
    Op::time_entry(
        OpId(id),
        ENTRY,
        TaskId(task),
        Hlc::new(1_000, 0, DeviceId(9)),
        TimeEntryChange::Deleted(false),
    )
}

fn assert_mismatch(result: Result<Vec<OpId>, StoreError>, op_id: u128, expected: u128) {
    match result {
        Err(StoreError::TaskMismatch {
            op_id: rejected,
            entry,
            expected: first,
            actual,
        }) => {
            assert_eq!(rejected, OpId(op_id));
            assert_eq!(entry, ENTRY);
            assert_eq!(first, TaskId(expected));
            assert_ne!(actual, first);
        }
        other => panic!("expected a task mismatch, got {other:?}"),
    }
}

#[tokio::test]
async fn accepts_more_ops_for_an_entry_on_its_task() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[entry_op(1, 7)]).await.unwrap();

    store.append(USER, &[entry_op(2, 7)]).await.unwrap();

    assert_eq!(seqs(&all(&store, USER).await), [1, 2]);
}

#[tokio::test]
async fn rejects_an_entry_moved_to_another_task() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[entry_op(1, 7)]).await.unwrap();

    assert_mismatch(store.append(USER, &[entry_op(2, 8)]).await, 2, 7);
    assert_eq!(ops(all(&store, USER).await), [entry_op(1, 7)]);
}

#[tokio::test]
async fn rejects_the_whole_batch_on_a_mismatch() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[entry_op(1, 7)]).await.unwrap();

    let result = store
        .append(USER, &[rename(2, "a"), entry_op(3, 8), rename(4, "b")])
        .await;

    assert_mismatch(result, 3, 7);
    assert_eq!(seqs(&all(&store, USER).await), [1]);
}

#[tokio::test]
async fn rejects_a_mismatch_within_one_batch() {
    let store = Store::in_memory().await.unwrap();

    let result = store.append(USER, &[entry_op(1, 7), entry_op(2, 8)]).await;

    assert_mismatch(result, 2, 7);
    assert!(all(&store, USER).await.is_empty());
}

#[tokio::test]
async fn does_not_recheck_retransmitted_ops() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[entry_op(1, 7)]).await.unwrap();

    let accepted = store.append(USER, &[entry_op(1, 8)]).await.unwrap();

    assert_eq!(accepted, [OpId(1)]);
    assert_eq!(ops(all(&store, USER).await), [entry_op(1, 7)]);
}

#[tokio::test]
async fn entries_of_different_users_are_independent() {
    let store = Store::in_memory().await.unwrap();
    add_user(&store, OTHER).await;
    store.append(USER, &[entry_op(1, 7)]).await.unwrap();

    store.append(OTHER, &[entry_op(1, 8)]).await.unwrap();

    assert_eq!(ops(all(&store, OTHER).await), [entry_op(1, 8)]);
}

/// A database file in a fresh directory, removed on drop.
struct TempDb(std::path::PathBuf);

impl TempDb {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("trackdo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> std::path::PathBuf {
        self.0.join("trackdo.db")
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn open_creates_and_reopens_a_file() {
    let db = TempDb::new("reopen");

    Store::open(&db.path())
        .await
        .unwrap()
        .append(USER, &[rename(1, "a")])
        .await
        .unwrap();
    let reopened = Store::open(&db.path()).await.unwrap();

    assert_eq!(ops(all(&reopened, USER).await), [rename(1, "a")]);
}

#[tokio::test]
async fn concurrent_appends_get_distinct_seqs() {
    let db = TempDb::new("concurrent");
    let store = Store::open(&db.path()).await.unwrap();

    let appends = (1..=20).map(|id| {
        let store = store.clone();
        async move { store.append(USER, &[rename(id, "x")]).await }
    });
    for result in join_spawned(appends).await {
        result.unwrap();
    }

    assert_eq!(seqs(&all(&store, USER).await), (1..=20).collect::<Vec<_>>());
}

async fn join_spawned<F: std::future::Future + Send + 'static>(
    futures: impl IntoIterator<Item = F>,
) -> Vec<F::Output>
where
    F::Output: Send + 'static,
{
    let handles: Vec<_> = futures.into_iter().map(tokio::spawn).collect();
    let mut outputs = Vec::new();
    for handle in handles {
        outputs.push(handle.await.unwrap());
    }
    outputs
}

#[tokio::test]
async fn reports_rows_no_valid_op_encodes_to() {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[rename(1, "a")]).await.unwrap();
    sqlx::query("UPDATE ops SET value_text = ' padded '")
        .execute(&store.pool)
        .await
        .unwrap();

    let result = store.ops_after(USER, None, 10).await;

    assert!(matches!(result, Err(super::StoreError::Corrupt(1))));
}

/// Reading back `op` after `update` changed its stored row reports the row.
async fn assert_corrupt_after(op: Op, update: &str) {
    let store = Store::in_memory().await.unwrap();
    store.append(USER, &[op]).await.unwrap();
    sqlx::query(update).execute(&store.pool).await.unwrap();

    let result = store.ops_after(USER, None, 10).await;

    assert!(matches!(result, Err(StoreError::Corrupt(1))), "{result:?}");
}

#[tokio::test]
async fn reports_notes_not_stored_as_written() {
    let note = TaskChange::Note(Note::new("a").unwrap());

    assert_corrupt_after(task_op(1, note), "UPDATE ops SET value_text = 'a '").await;
}

#[tokio::test]
async fn reports_tag_names_not_stored_as_written() {
    let name = TagChange::Name(TagName::new("a").unwrap());
    let op = Op::tag(OpId(1), TagId(3), Hlc::new(1_000, 0, DeviceId(9)), name);

    assert_corrupt_after(op, "UPDATE ops SET value_text = ' a'").await;
}

fn folder_op(change: FolderChange) -> Op {
    Op::folder(
        OpId(1),
        FolderId(4),
        Hlc::new(1_000, 0, DeviceId(9)),
        change,
    )
}

#[tokio::test]
async fn reports_folder_names_not_stored_as_written() {
    let name = FolderChange::Name(FolderName::new("a").unwrap());

    assert_corrupt_after(folder_op(name), "UPDATE ops SET value_text = ' a'").await;
}

#[tokio::test]
async fn reports_folder_positions_no_position_has() {
    for stored in ["", "V0", "V-"] {
        let position = FolderChange::Position(Position::parse("V").unwrap());
        let update = format!("UPDATE ops SET value_text = '{stored}'");

        assert_corrupt_after(folder_op(position), &update).await;
    }
}

fn weekly() -> TaskChange {
    let rule = RRule::parse("FREQ=WEEKLY;BYDAY=MO,TH").unwrap();
    let start = Date::new(2026, 11, 2).unwrap();
    TaskChange::Recurrence(Some(
        Recurrence::new(rule, start, RecurrenceBasis::Due).unwrap(),
    ))
}

#[tokio::test]
async fn reports_recurrence_rules_not_in_canonical_form() {
    let update = "UPDATE ops SET value_text = 'FREQ=WEEKLY;BYDAY=TH,MO'";

    assert_corrupt_after(task_op(1, weekly()), update).await;
}

#[tokio::test]
async fn reports_recurrences_counted_from_completion() {
    let update =
        "UPDATE ops SET value_text = 'FREQ=DAILY;COUNT=3', recurrence_basis = 'completion'";

    assert_corrupt_after(task_op(1, weekly()), update).await;
}

#[tokio::test]
async fn reports_recurrence_starts_out_of_range() {
    let update = "UPDATE ops SET recurrence_start = '0000-01-01'";

    assert_corrupt_after(task_op(1, weekly()), update).await;
}

/// The `CHECK` keeps such estimates out, so they are written past it.
async fn assert_estimate_corrupt(minutes: i64) {
    let estimate = TaskChange::Estimate(Some(Estimate::from_minutes(90).unwrap()));
    let update =
        format!("PRAGMA ignore_check_constraints = ON; UPDATE ops SET value_int = {minutes}");

    assert_corrupt_after(task_op(1, estimate), &update).await;
}

#[tokio::test]
async fn reports_estimates_of_no_minutes() {
    assert_estimate_corrupt(0).await;
}

#[tokio::test]
async fn reports_estimates_over_the_maximum() {
    assert_estimate_corrupt(60_001).await;
}

fn occurrence_op(id: u128, outcome: Outcome) -> Op {
    let resolution = Resolution {
        outcome,
        at: Timestamp(1_730_000_000_000),
    };
    Op::occurrence(
        OpId(id),
        TaskId(7),
        Date::new(2026, 11, 2).unwrap(),
        Hlc::new(1_000, 0, DeviceId(9)),
        OccurrenceChange::Resolution(resolution),
    )
}

#[tokio::test]
async fn stores_done_and_skipped_occurrences() {
    let store = Store::in_memory().await.unwrap();
    let written = [
        occurrence_op(1, Outcome::Done),
        occurrence_op(2, Outcome::Skipped),
    ];
    store.append(USER, &written).await.unwrap();

    assert_eq!(ops(all(&store, USER).await), written);
}

#[tokio::test]
async fn reports_occurrence_dates_out_of_range() {
    let update = "UPDATE ops SET occurrence_date = '0000-01-01'";

    assert_corrupt_after(occurrence_op(1, Outcome::Done), update).await;
}

/// The `CHECK` keeps unknown outcomes out, so one is written past it.
#[tokio::test]
async fn reports_unknown_outcomes() {
    let update = "PRAGMA ignore_check_constraints = ON; UPDATE ops SET value_text = 'missed'";

    assert_corrupt_after(occurrence_op(1, Outcome::Done), update).await;
}

#[tokio::test]
async fn reports_due_dates_out_of_range() {
    let due = TaskChange::Due(Some(Date::new(2024, 1, 1).unwrap()));

    assert_corrupt_after(task_op(1, due), "UPDATE ops SET value_text = '0000-01-01'").await;
}

fn any_hlc() -> impl Strategy<Value = Hlc> {
    (any::<u64>(), any::<u32>(), any::<u128>())
        .prop_map(|(wall, counter, device)| Hlc::new(wall, counter, DeviceId(device)))
}

fn any_task_change() -> impl Strategy<Value = TaskChange> {
    prop_oneof![
        "[a-zあ-ん]{1,8}( [a-z]{1,8})?".prop_map(|s| TaskChange::Title(Title::new(&s).unwrap())),
        prop::sample::select(vec![TaskStatus::Todo, TaskStatus::Done]).prop_map(TaskChange::Status),
        any::<bool>().prop_map(TaskChange::Deleted),
        prop::sample::select(vec![
            TaskPriority::None,
            TaskPriority::Low,
            TaskPriority::Medium,
            TaskPriority::High,
        ])
        .prop_map(TaskChange::Priority),
        "[a-z \n\r]{0,12}".prop_map(|s| TaskChange::Note(Note::new(&s).unwrap())),
        prop::option::of(any_date()).prop_map(TaskChange::Due),
        prop::option::of(any::<u64>().prop_map(Timestamp)).prop_map(TaskChange::ScheduledAt),
        prop::option::of(any::<u128>().prop_map(TaskId)).prop_map(TaskChange::Parent),
        (any::<u128>(), any::<bool>()).prop_map(|(tag, tagged)| TaskChange::Tag {
            tag: TagId(tag),
            tagged,
        }),
        prop::option::of(any_recurrence()).prop_map(TaskChange::Recurrence),
        prop::option::of(
            (1..=MAX_ESTIMATE_MINUTES).prop_map(|minutes| Estimate::from_minutes(minutes).unwrap())
        )
        .prop_map(TaskChange::Estimate),
        any::<u64>().prop_map(|start| TaskChange::OccurrenceStart(Timestamp(start))),
        any::<bool>().prop_map(TaskChange::Paused),
        prop::option::of(any::<u128>().prop_map(FolderId)).prop_map(TaskChange::Folder),
    ]
}

fn any_recurrence() -> impl Strategy<Value = Recurrence> {
    let rule = prop::sample::select(vec![
        "FREQ=DAILY",
        "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,TH",
        "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
        "FREQ=YEARLY;COUNT=3",
    ])
    .prop_map(|rule| RRule::parse(rule).unwrap());
    let basis = prop::sample::select(vec![RecurrenceBasis::Due, RecurrenceBasis::Completion]);
    (rule, any_date(), basis).prop_filter_map("COUNT from completion", |(rule, start, basis)| {
        Recurrence::new(rule, start, basis).ok()
    })
}

fn any_date() -> impl Strategy<Value = Date> {
    (1u16..=9999, 1u8..=12, 1u8..=31).prop_filter_map("not a date", |(year, month, day)| {
        Date::new(year, month, day).ok()
    })
}

fn any_tag_change() -> impl Strategy<Value = TagChange> {
    prop_oneof![
        "[a-zあ-ん]{1,8}( [a-z]{1,8})?".prop_map(|s| TagChange::Name(TagName::new(&s).unwrap())),
        any::<bool>().prop_map(TagChange::Deleted),
        prop::option::of(prop::sample::select(TagColor::ALL.to_vec())).prop_map(TagChange::Color),
    ]
}

fn any_folder_change() -> impl Strategy<Value = FolderChange> {
    prop_oneof![
        "[a-zあ-ん]{1,8}( [a-z]{1,8})?"
            .prop_map(|s| FolderChange::Name(FolderName::new(&s).unwrap())),
        any::<bool>().prop_map(FolderChange::Deleted),
        prop::option::of(prop::sample::select(TagColor::ALL.to_vec()))
            .prop_map(FolderChange::Color),
        "[0-9A-Za-z]{0,7}[1-9A-Za-z]"
            .prop_map(|s| FolderChange::Position(Position::parse(&s).unwrap())),
    ]
}

fn any_occurrence_change() -> impl Strategy<Value = OccurrenceChange> {
    (
        prop::sample::select(vec![Outcome::Done, Outcome::Skipped]),
        any::<u64>(),
    )
        .prop_map(|(outcome, at)| {
            OccurrenceChange::Resolution(Resolution {
                outcome,
                at: Timestamp(at),
            })
        })
}

fn any_entry_change() -> impl Strategy<Value = TimeEntryChange> {
    let time = any::<u64>().prop_map(Timestamp);
    prop_oneof![
        time.clone().prop_map(TimeEntryChange::StartedAt),
        prop::option::of(time).prop_map(TimeEntryChange::StoppedAt),
        any::<bool>().prop_map(TimeEntryChange::Deleted),
    ]
}

fn any_op() -> impl Strategy<Value = Op> {
    let task = (any::<u128>(), any::<u128>(), any_hlc(), any_task_change())
        .prop_map(|(op, task, hlc, change)| Op::task(OpId(op), TaskId(task), hlc, change));
    let entry = (
        any::<u128>(),
        any::<u128>(),
        any::<u128>(),
        any_hlc(),
        any_entry_change(),
    )
        .prop_map(|(op, entry, task, hlc, change)| {
            Op::time_entry(OpId(op), TimeEntryId(entry), TaskId(task), hlc, change)
        });
    let tag = (any::<u128>(), any::<u128>(), any_hlc(), any_tag_change())
        .prop_map(|(op, tag, hlc, change)| Op::tag(OpId(op), TagId(tag), hlc, change));
    let folder = (any::<u128>(), any::<u128>(), any_hlc(), any_folder_change())
        .prop_map(|(op, folder, hlc, change)| Op::folder(OpId(op), FolderId(folder), hlc, change));
    let occurrence = (
        any::<u128>(),
        any::<u128>(),
        any_date(),
        any_hlc(),
        any_occurrence_change(),
    )
        .prop_map(|(op, task, date, hlc, change)| {
            Op::occurrence(OpId(op), TaskId(task), date, hlc, change)
        });
    prop_oneof![task, entry, tag, folder, occurrence]
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn stored_ops_read_back_unchanged(op in any_op()) {
        let stored = block_on(async {
            let store = Store::in_memory().await.unwrap();
            store.append(USER, std::slice::from_ref(&op)).await.unwrap();
            all(&store, USER).await
        });

        prop_assert_eq!(stored, vec![(Seq(1), op)]);
    }
}
