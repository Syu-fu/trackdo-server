use sqlx::SqlitePool;
use sqlx::migrate::Migrate;
use trackdo_core::hlc::{DeviceId, Hlc};
use trackdo_core::op::{Op, OpId, Seq};
use trackdo_core::task::{TaskChange, TaskId, TaskStatus};
use trackdo_core::time_entry::{TimeEntryChange, TimeEntryId, Timestamp};
use trackdo_core::title::Title;

use super::{Store, UserId, memory_pool};

const UUID: u128 = 0x0707_0707_0707_0707_0707_0707_0707_0707;
const ID: [u8; 16] = UUID.to_be_bytes();

/// One `ops` row by its columns, every id being [`ID`] when present.
#[derive(Clone, Copy)]
struct Row {
    target: &'static str,
    task_id: bool,
    entry_id: bool,
    tag_id: bool,
    field: &'static str,
    value_text: Option<&'static str>,
    value_int: Option<i64>,
    value_id: bool,
    folder_id: bool,
    /// `recurrence_start` and `recurrence_basis`.
    recurrence: Option<(&'static str, &'static str)>,
    occurrence_date: Option<&'static str>,
}

const fn task(
    field: &'static str,
    value_text: Option<&'static str>,
    value_int: Option<i64>,
) -> Row {
    Row {
        target: "task",
        task_id: true,
        entry_id: false,
        tag_id: false,
        field,
        value_text,
        value_int,
        value_id: false,
        folder_id: false,
        recurrence: None,
        occurrence_date: None,
    }
}

const fn tag(field: &'static str, value_text: Option<&'static str>, value_int: Option<i64>) -> Row {
    Row {
        target: "tag",
        task_id: false,
        tag_id: true,
        ..task(field, value_text, value_int)
    }
}

const fn folder(
    field: &'static str,
    value_text: Option<&'static str>,
    value_int: Option<i64>,
) -> Row {
    Row {
        target: "folder",
        task_id: false,
        folder_id: true,
        ..task(field, value_text, value_int)
    }
}

const fn occurrence(
    value_text: Option<&'static str>,
    value_int: Option<i64>,
    date: &'static str,
) -> Row {
    Row {
        target: "occurrence",
        occurrence_date: Some(date),
        ..task("resolution", value_text, value_int)
    }
}

const fn entry(field: &'static str, value_int: Option<i64>) -> Row {
    Row {
        target: "time_entry",
        entry_id: true,
        ..task(field, None, value_int)
    }
}

/// A database with the migrations up to `version` applied.
async fn pool_at(version: i64) -> SqlitePool {
    let pool = memory_pool().await.unwrap();
    let migrator = sqlx::migrate!();
    let mut conn = pool.acquire().await.unwrap();
    conn.ensure_migrations_table().await.unwrap();
    for migration in migrator.iter().filter(|m| m.version <= version) {
        conn.apply(migration).await.unwrap();
    }
    drop(conn);
    pool
}

/// As servers up to v0.2 left the database.
async fn v1_pool() -> SqlitePool {
    pool_at(1).await
}

async fn migrated_pool() -> SqlitePool {
    let pool = v1_pool().await;
    sqlx::migrate!().run(&pool).await.unwrap();
    pool
}

async fn insert_v1(pool: &SqlitePool, seq: i64, row: Row) {
    sqlx::query(
        "INSERT INTO ops (user_id, seq, op_id, hlc_wall_ms, hlc_counter, hlc_device, \
                          target, task_id, entry_id, field, value_text, value_int) \
         VALUES (1, ?, ?, 1000, 0, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(seq)
    .bind(op_id(seq))
    .bind(ID.to_vec())
    .bind(row.target)
    .bind(ID.to_vec())
    .bind(row.entry_id.then(|| ID.to_vec()))
    .bind(row.field)
    .bind(row.value_text)
    .bind(row.value_int)
    .execute(pool)
    .await
    .unwrap();
}

/// A row without a recurrence, a folder or an occurrence date leaves their
/// columns out, so it fits databases from before they were added too.
async fn insert(pool: &SqlitePool, seq: i64, row: Row) -> Result<(), sqlx::Error> {
    let id = |present: bool| present.then(|| ID.to_vec());
    let mut columns = String::new();
    let mut values = String::new();
    if row.recurrence.is_some() {
        columns.push_str(", recurrence_start, recurrence_basis");
        values.push_str(", ?, ?");
    }
    if row.folder_id {
        columns.push_str(", folder_id");
        values.push_str(", ?");
    }
    if row.occurrence_date.is_some() {
        columns.push_str(", occurrence_date");
        values.push_str(", ?");
    }
    let sql = format!(
        "INSERT INTO ops (user_id, seq, op_id, hlc_wall_ms, hlc_counter, hlc_device, \
                          target, task_id, entry_id, tag_id, field, value_text, value_int, \
                          value_id{columns}) \
         VALUES (1, ?, ?, 1000, 0, ?, ?, ?, ?, ?, ?, ?, ?, ?{values})"
    );
    let query = sqlx::query(&sql)
        .bind(seq)
        .bind(op_id(seq))
        .bind(ID.to_vec())
        .bind(row.target)
        .bind(id(row.task_id))
        .bind(id(row.entry_id))
        .bind(id(row.tag_id))
        .bind(row.field)
        .bind(row.value_text)
        .bind(row.value_int)
        .bind(id(row.value_id));
    let query = match row.recurrence {
        Some((start, basis)) => query.bind(start).bind(basis),
        None => query,
    };
    let query = if row.folder_id {
        query.bind(ID.to_vec())
    } else {
        query
    };
    let query = match row.occurrence_date {
        Some(date) => query.bind(date),
        None => query,
    };
    query.execute(pool).await.map(|_| ())
}

fn op_id(seq: i64) -> Vec<u8> {
    u128::try_from(seq).unwrap().to_be_bytes().to_vec()
}

const V1_ROWS: [Row; 7] = [
    task("title", Some("a"), None),
    task("status", Some("todo"), None),
    task("status", Some("done"), None),
    task("deleted", None, Some(1)),
    entry("started_at", Some(5)),
    entry("stopped_at", None),
    entry("deleted", Some(0)),
];

#[tokio::test]
async fn keeps_the_ops_stored_before_the_migration() {
    let pool = v1_pool().await;
    for (seq, row) in (1..).zip(V1_ROWS) {
        insert_v1(&pool, seq, row).await;
    }

    sqlx::migrate!().run(&pool).await.unwrap();

    let hlc = Hlc::new(1_000, 0, DeviceId(UUID));
    let task = |seq: u64, change| {
        (
            Seq(seq),
            Op::task(OpId(seq.into()), TaskId(UUID), hlc, change),
        )
    };
    let entry = |seq: u64, change| {
        let op = Op::time_entry(
            OpId(seq.into()),
            TimeEntryId(UUID),
            TaskId(UUID),
            hlc,
            change,
        );
        (Seq(seq), op)
    };
    let store = Store { pool };
    assert_eq!(
        store.ops_after(UserId::DEFAULT, None, 100).await.unwrap(),
        [
            task(1, TaskChange::Title(Title::new("a").unwrap())),
            task(2, TaskChange::Status(TaskStatus::Todo)),
            task(3, TaskChange::Status(TaskStatus::Done)),
            task(4, TaskChange::Deleted(true)),
            entry(5, TimeEntryChange::StartedAt(Timestamp(5))),
            entry(6, TimeEntryChange::StoppedAt(None)),
            entry(7, TimeEntryChange::Deleted(false)),
        ]
    );
}

const fn with_tag(row: Row) -> Row {
    Row {
        tag_id: true,
        ..row
    }
}

const fn with_value_id(row: Row) -> Row {
    Row {
        value_id: true,
        ..row
    }
}

const fn without_task(row: Row) -> Row {
    Row {
        task_id: false,
        ..row
    }
}

const fn with_folder(row: Row) -> Row {
    Row {
        folder_id: true,
        ..row
    }
}

const fn on(row: Row, date: &'static str) -> Row {
    Row {
        occurrence_date: Some(date),
        ..row
    }
}

const fn recurring(row: Row, start: &'static str, basis: &'static str) -> Row {
    Row {
        recurrence: Some((start, basis)),
        ..row
    }
}

const WEEKLY: Option<&str> = Some("FREQ=WEEKLY;BYDAY=MO,TH");

/// Every shape a valid op is stored as.
const ACCEPTED: [Row; 52] = [
    V1_ROWS[0],
    V1_ROWS[1],
    V1_ROWS[2],
    V1_ROWS[3],
    V1_ROWS[4],
    V1_ROWS[5],
    V1_ROWS[6],
    task("priority", Some("none"), None),
    task("priority", Some("low"), None),
    task("priority", Some("medium"), None),
    task("priority", Some("high"), None),
    task("note", Some(""), None),
    task("note", Some("two\nlines"), None),
    task("due", Some("2024-02-29"), None),
    task("due", None, None),
    task("scheduled_at", None, Some(5)),
    task("scheduled_at", None, None),
    with_value_id(task("parent", None, None)),
    task("parent", None, None),
    with_tag(task("tag", None, Some(1))),
    with_tag(task("tag", None, Some(0))),
    tag("name", Some("work"), None),
    tag("deleted", None, Some(1)),
    tag("color", Some("red"), None),
    tag("color", Some("orange"), None),
    tag("color", Some("yellow"), None),
    tag("color", Some("green"), None),
    tag("color", Some("blue"), None),
    tag("color", Some("purple"), None),
    tag("color", Some("pink"), None),
    tag("color", Some("gray"), None),
    tag("color", None, None),
    recurring(task("recurrence", WEEKLY, None), "2026-11-02", "due"),
    recurring(task("recurrence", WEEKLY, None), "2026-11-02", "completion"),
    task("recurrence", None, None),
    task("estimate", None, Some(1)),
    task("estimate", None, Some(60_000)),
    task("estimate", None, None),
    task("occurrence_start", None, Some(1_730_100_000_000)),
    task("occurrence_start", None, Some(-1)),
    task("paused", None, Some(1)),
    task("paused", None, Some(0)),
    with_value_id(task("folder", None, None)),
    task("folder", None, None),
    folder("name", Some("work"), None),
    folder("deleted", None, Some(1)),
    folder("color", Some("blue"), None),
    folder("color", None, None),
    folder("position", Some("V"), None),
    occurrence(Some("done"), Some(1_730_000_000_000), "2026-11-02"),
    occurrence(Some("skipped"), Some(1_730_000_000_000), "2024-02-29"),
    occurrence(Some("done"), Some(-1), "2026-11-02"),
];

const REJECTED: [Row; 75] = [
    without_task(task("title", Some("a"), None)),
    with_tag(task("title", Some("a"), None)),
    with_value_id(task("title", Some("a"), None)),
    without_task(entry("started_at", Some(5))),
    with_tag(entry("started_at", Some(5))),
    task("priority", Some("urgent"), None),
    task("priority", None, None),
    task("note", None, None),
    task("due", Some("2023-02-29"), None),
    task("due", Some("2024-2-1"), None),
    task("due", None, Some(5)),
    task("scheduled_at", Some("5"), None),
    task("parent", None, Some(5)),
    task("tag", None, Some(1)),
    with_tag(task("tag", None, Some(2))),
    with_tag(Row {
        task_id: true,
        ..tag("name", Some("work"), None)
    }),
    tag("name", None, None),
    tag("deleted", None, Some(2)),
    tag("color", Some("teal"), None),
    tag("color", Some("Red"), None),
    tag("color", None, Some(0)),
    task("recurrence", WEEKLY, None),
    recurring(task("recurrence", None, None), "2026-11-02", "due"),
    recurring(task("recurrence", WEEKLY, None), "2026-02-30", "due"),
    recurring(task("recurrence", WEEKLY, None), "2026-11-02", "weekly"),
    recurring(task("recurrence", WEEKLY, Some(1)), "2026-11-02", "due"),
    recurring(task("title", Some("a"), None), "2026-11-02", "due"),
    recurring(entry("started_at", Some(5)), "2026-11-02", "due"),
    recurring(tag("name", Some("work"), None), "2026-11-02", "due"),
    task("estimate", None, Some(0)),
    task("estimate", None, Some(60_001)),
    task("estimate", Some("90"), None),
    recurring(task("estimate", None, Some(90)), "2026-11-02", "due"),
    task("occurrence_start", None, None),
    task("occurrence_start", Some("5"), Some(5)),
    task("paused", None, Some(2)),
    task("paused", None, None),
    task("paused", Some("1"), Some(1)),
    with_value_id(task("paused", None, Some(1))),
    task("folder", Some("x"), None),
    task("folder", None, Some(1)),
    with_folder(task("title", Some("a"), None)),
    with_folder(task("folder", None, None)),
    with_folder(entry("started_at", Some(5))),
    with_folder(tag("name", Some("work"), None)),
    Row {
        folder_id: false,
        ..folder("name", Some("work"), None)
    },
    Row {
        task_id: true,
        ..folder("name", Some("work"), None)
    },
    with_tag(folder("name", Some("work"), None)),
    with_value_id(folder("name", Some("work"), None)),
    recurring(folder("name", Some("work"), None), "2026-11-02", "due"),
    folder("name", None, None),
    folder("deleted", None, Some(2)),
    folder("color", Some("teal"), None),
    folder("position", None, None),
    folder("position", Some("V"), Some(1)),
    folder("title", Some("a"), None),
    Row {
        occurrence_date: None,
        ..occurrence(Some("done"), Some(5), "2026-11-02")
    },
    occurrence(Some("done"), Some(5), "2023-02-29"),
    occurrence(Some("done"), Some(5), "2026-11-2"),
    occurrence(Some("done"), Some(5), "2026-11-02T00:00"),
    occurrence(Some("missed"), Some(5), "2026-11-02"),
    occurrence(Some("Done"), Some(5), "2026-11-02"),
    occurrence(None, Some(5), "2026-11-02"),
    occurrence(Some("done"), None, "2026-11-02"),
    without_task(occurrence(Some("done"), Some(5), "2026-11-02")),
    with_tag(occurrence(Some("done"), Some(5), "2026-11-02")),
    with_value_id(occurrence(Some("done"), Some(5), "2026-11-02")),
    with_folder(occurrence(Some("done"), Some(5), "2026-11-02")),
    Row {
        entry_id: true,
        ..occurrence(Some("done"), Some(5), "2026-11-02")
    },
    recurring(
        occurrence(Some("done"), Some(5), "2026-11-02"),
        "2026-11-02",
        "due",
    ),
    Row {
        field: "title",
        ..occurrence(Some("done"), Some(5), "2026-11-02")
    },
    on(task("title", Some("a"), None), "2026-11-02"),
    on(entry("started_at", Some(5)), "2026-11-02"),
    on(tag("name", Some("work"), None), "2026-11-02"),
    on(folder("name", Some("work"), None), "2026-11-02"),
];

/// The columns of `ops`, in table order.
async fn columns(pool: &SqlitePool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM pragma_table_info('ops') ORDER BY cid")
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Every row by `columns`, as SQL literals, in seq order.
async fn dump(pool: &SqlitePool, columns: &[String]) -> Vec<String> {
    let columns = columns
        .iter()
        .map(|column| format!("quote({column})"))
        .collect::<Vec<_>>()
        .join(" || ',' || ");
    sqlx::query_scalar(&format!("SELECT {columns} FROM ops ORDER BY user_id, seq"))
        .fetch_all(pool)
        .await
        .unwrap()
}

/// Rows stored with the migrations up to `version` read the same after the
/// rest, in every column they had.
async fn assert_rows_kept_from(version: i64, rows: &[Row]) {
    let pool = pool_at(version).await;
    for (seq, row) in (1..).zip(rows) {
        insert(&pool, seq, *row).await.unwrap();
    }
    let columns = columns(&pool).await;
    let before = dump(&pool, &columns).await;

    sqlx::migrate!().run(&pool).await.unwrap();

    assert_eq!(dump(&pool, &columns).await, before);
}

#[tokio::test]
async fn keeps_the_ops_stored_by_v0_3() {
    assert_rows_kept_from(2, &ACCEPTED[..23]).await;
}

#[tokio::test]
async fn keeps_the_ops_stored_by_v0_4() {
    assert_rows_kept_from(3, &ACCEPTED[..32]).await;
}

#[tokio::test]
async fn keeps_the_ops_stored_by_v0_5() {
    assert_rows_kept_from(4, &ACCEPTED[..35]).await;
}

#[tokio::test]
async fn keeps_the_ops_stored_by_v0_6() {
    assert_rows_kept_from(5, &ACCEPTED[..40]).await;
}

#[tokio::test]
async fn keeps_the_ops_stored_by_v0_7() {
    assert_rows_kept_from(6, &ACCEPTED[..49]).await;
}

#[tokio::test]
async fn accepts_every_kind_of_op() {
    let pool = migrated_pool().await;
    for (seq, row) in (1..).zip(ACCEPTED) {
        let result = insert(&pool, seq, row).await;

        assert!(result.is_ok(), "row {seq}: {result:?}");
    }
}

#[tokio::test]
async fn rejects_rows_no_op_is_stored_as() {
    let pool = migrated_pool().await;
    for (seq, row) in (1..).zip(REJECTED) {
        let error = insert(&pool, seq, row).await.err();

        let message = error
            .as_ref()
            .and_then(|e| e.as_database_error())
            .map(|e| e.message());
        assert!(
            message.is_some_and(|m| m.starts_with("CHECK constraint failed")),
            "row {seq}: {error:?}"
        );
    }
}

#[tokio::test]
async fn still_finds_the_first_op_of_an_entry_by_index() {
    let pool = migrated_pool().await;

    let indexes: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'ops' AND sql IS NOT NULL")
            .fetch_all(&pool)
            .await
            .unwrap();

    assert_eq!(indexes, ["ops_entry"]);
}
