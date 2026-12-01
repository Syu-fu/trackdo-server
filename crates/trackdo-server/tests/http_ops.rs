mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};

use trackdo_core::date::Date;
use trackdo_core::estimate::Estimate;
use trackdo_core::folder::{FolderChange, FolderId, FolderName};
use trackdo_core::hlc::{DeviceId, Hlc};
use trackdo_core::note::{MAX_NOTE_CHARS, Note};
use trackdo_core::occurrence::{OccurrenceChange, Outcome, Resolution};
use trackdo_core::op::{Op, OpId, Seq};
use trackdo_core::position::Position;
use trackdo_core::recurrence::{Recurrence, RecurrenceBasis};
use trackdo_core::rrule::RRule;
use trackdo_core::tag::{TagChange, TagColor, TagId, TagName};
use trackdo_core::task::{TaskChange, TaskId};
use trackdo_core::time_entry::{TimeEntryChange, TimeEntryId, Timestamp};
use trackdo_core::title::Title;
use trackdo_protocol::op::OpDto;
use trackdo_server::store::{Store, UserId};

use common::{Reply, app, authorized, send};

fn rename(id: u128, title: &str) -> Op {
    Op::task(
        OpId(id),
        TaskId(7),
        Hlc::new(1_000, 0, DeviceId(9)),
        TaskChange::Title(Title::new(title).unwrap()),
    )
}

fn entry_op(id: u128, task: u128) -> Op {
    Op::time_entry(
        OpId(id),
        TimeEntryId(0xe),
        TaskId(task),
        Hlc::new(1_000, 0, DeviceId(9)),
        TimeEntryChange::Deleted(false),
    )
}

fn wire(ops: &[Op]) -> Value {
    serde_json::to_value(ops.iter().map(OpDto::from).collect::<Vec<_>>()).unwrap()
}

fn uuid(id: u128) -> String {
    uuid::Uuid::from_u128(id).to_string()
}

async fn post(app: &axum::Router, body: impl Into<Body>) -> Reply {
    let request = authorized("POST", "/ops")
        .header("content-type", "application/json")
        .body(body.into())
        .unwrap();
    send(app, request).await
}

async fn post_json(app: &axum::Router, body: &Value) -> Reply {
    post(app, body.to_string()).await
}

async fn stored(store: &Store) -> Vec<Op> {
    store
        .ops_after(UserId::DEFAULT, None, u32::MAX)
        .await
        .unwrap()
        .into_iter()
        .map(|(_, op)| op)
        .collect()
}

#[tokio::test]
async fn stores_ops_and_acknowledges_them() {
    let (app, store) = app().await;
    let ops = [rename(1, "a"), rename(2, "b")];

    let reply = post_json(&app, &wire(&ops)).await;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json(), json!({ "accepted": [uuid(1), uuid(2)] }));
    assert_eq!(stored(&store).await, ops);
}

#[tokio::test]
async fn stores_task_attributes_and_tags() {
    let (app, store) = app().await;
    let hlc = Hlc::new(1_000, 0, DeviceId(9));
    let ops = [
        Op::task(OpId(1), TaskId(7), hlc, TaskChange::Parent(Some(TaskId(8)))),
        Op::task(
            OpId(2),
            TaskId(7),
            hlc,
            TaskChange::Due(Some(Date::new(2026, 10, 25).unwrap())),
        ),
        Op::task(
            OpId(3),
            TaskId(7),
            hlc,
            TaskChange::Tag {
                tag: TagId(5),
                tagged: true,
            },
        ),
        Op::tag(
            OpId(4),
            TagId(5),
            hlc,
            TagChange::Name(TagName::new("work").unwrap()),
        ),
        Op::tag(
            OpId(5),
            TagId(5),
            hlc,
            TagChange::Color(Some(TagColor::Blue)),
        ),
        Op::task(
            OpId(6),
            TaskId(7),
            hlc,
            TaskChange::Recurrence(Some(
                Recurrence::new(
                    RRule::parse("FREQ=WEEKLY;BYDAY=MO,TH").unwrap(),
                    Date::new(2026, 11, 2).unwrap(),
                    RecurrenceBasis::Completion,
                )
                .unwrap(),
            )),
        ),
        Op::task(OpId(7), TaskId(8), hlc, TaskChange::Recurrence(None)),
        Op::task(
            OpId(8),
            TaskId(7),
            hlc,
            TaskChange::Estimate(Some(Estimate::from_minutes(90).unwrap())),
        ),
        Op::task(OpId(9), TaskId(8), hlc, TaskChange::Estimate(None)),
        Op::task(
            OpId(10),
            TaskId(7),
            hlc,
            TaskChange::OccurrenceStart(Timestamp(1_730_100_000_000)),
        ),
        Op::task(OpId(11), TaskId(7), hlc, TaskChange::Paused(true)),
        Op::task(
            OpId(12),
            TaskId(7),
            hlc,
            TaskChange::Folder(Some(FolderId(6))),
        ),
        Op::task(OpId(13), TaskId(8), hlc, TaskChange::Folder(None)),
        Op::folder(
            OpId(14),
            FolderId(6),
            hlc,
            FolderChange::Name(FolderName::new("home").unwrap()),
        ),
        Op::folder(OpId(15), FolderId(6), hlc, FolderChange::Deleted(false)),
        Op::folder(OpId(16), FolderId(6), hlc, FolderChange::Color(None)),
        Op::folder(
            OpId(17),
            FolderId(6),
            hlc,
            FolderChange::Position(Position::parse("V").unwrap()),
        ),
        Op::occurrence(
            OpId(18),
            TaskId(7),
            Date::new(2026, 11, 2).unwrap(),
            hlc,
            OccurrenceChange::Resolution(Resolution {
                outcome: Outcome::Skipped,
                at: Timestamp(1_730_000_000_000),
            }),
        ),
    ];

    let reply = post_json(&app, &wire(&ops)).await;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(stored(&store).await, ops);
}

#[tokio::test]
async fn acknowledges_retransmissions_without_storing_them_again() {
    let (app, store) = app().await;
    post_json(&app, &wire(&[rename(1, "a")])).await;

    let reply = post_json(&app, &wire(&[rename(1, "a"), rename(2, "b")])).await;

    assert_eq!(reply.json(), json!({ "accepted": [uuid(1), uuid(2)] }));
    let seqs: Vec<Seq> = store
        .ops_after(UserId::DEFAULT, None, u32::MAX)
        .await
        .unwrap()
        .into_iter()
        .map(|(seq, _)| seq)
        .collect();
    assert_eq!(seqs, [Seq(1), Seq(2)]);
}

#[tokio::test]
async fn accepts_an_empty_batch() {
    let (app, _) = app().await;

    let reply = post_json(&app, &json!([])).await;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json(), json!({ "accepted": [] }));
}

#[tokio::test]
async fn requires_a_token_before_reading_the_body() {
    let (app, _) = app().await;
    let request = Request::post("/ops")
        .header("trackdo-protocol", "9")
        .body(Body::from("not json"))
        .unwrap();

    let reply = send(&app, request).await;

    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn requires_the_protocol_version() {
    let (app, _) = app().await;
    let request = Request::post("/ops")
        .header("authorization", "Bearer secret")
        .header("content-type", "application/json")
        .body(Body::from("[]"))
        .unwrap();

    let reply = send(&app, request).await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error_code(), json!("unsupported_protocol_version"));
}

#[tokio::test]
async fn rejects_malformed_json() {
    let (app, _) = app().await;

    let reply = post(&app, "[{").await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error_code(), json!("invalid_json"));
}

#[tokio::test]
async fn rejects_json_that_is_not_ops() {
    let (app, _) = app().await;
    let mut body = wire(&[rename(1, "a")]);
    body[0]["target"]["change"] = json!({ "field": "status", "value": "doing" });

    let reply = post_json(&app, &body).await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error_code(), json!("invalid_json"));
}

#[tokio::test]
async fn rejects_a_missing_content_type() {
    let (app, _) = app().await;
    let request = authorized("POST", "/ops").body(Body::from("[]")).unwrap();

    let reply = send(&app, request).await;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error_code(), json!("invalid_json"));
}

#[tokio::test]
async fn rejects_the_batch_when_an_op_is_invalid() {
    let (app, store) = app().await;
    let mut body = wire(&[rename(1, "a"), rename(2, "b")]);
    body[1]["target"]["change"]["value"] = json!(" padded ");

    let reply = post_json(&app, &body).await;

    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(reply.error_code(), json!("invalid_op"));
    assert_eq!(reply.json()["error"]["op_id"], json!(uuid(2)));
    assert!(stored(&store).await.is_empty());
}

#[tokio::test]
async fn rejects_the_batch_when_an_entry_changes_task() {
    let (app, store) = app().await;
    post_json(&app, &wire(&[entry_op(1, 7)])).await;

    let reply = post_json(&app, &wire(&[rename(2, "a"), entry_op(3, 8)])).await;

    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.error_code(), json!("task_mismatch"));
    assert_eq!(reply.json()["error"]["op_id"], json!(uuid(3)));
    assert_eq!(stored(&store).await, [entry_op(1, 7)]);
}

#[tokio::test]
async fn rejects_more_than_500_ops() {
    let (app, store) = app().await;
    let ops: Vec<Op> = (1..=501).map(|id| rename(id, "x")).collect();

    let reply = post_json(&app, &wire(&ops)).await;

    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(reply.error_code(), json!("too_large"));
    assert!(stored(&store).await.is_empty());
}

#[tokio::test]
async fn accepts_exactly_500_ops() {
    let (app, _) = app().await;
    let ops: Vec<Op> = (1..=500).map(|id| rename(id, "x")).collect();

    let reply = post_json(&app, &wire(&ops)).await;

    assert_eq!(reply.status, StatusCode::OK);
}

#[tokio::test]
async fn accepts_500_ops_with_the_longest_notes() {
    let (app, _) = app().await;
    // Control characters are escaped to six bytes each, the most any
    // character takes in JSON.
    let note = Note::new(&"\u{1}".repeat(MAX_NOTE_CHARS)).unwrap();
    let hlc = Hlc::new(u64::MAX, u32::MAX, DeviceId(u128::MAX));
    let ops: Vec<Op> = (1..=500)
        .map(|id| {
            Op::task(
                OpId(id),
                TaskId(u128::MAX),
                hlc,
                TaskChange::Note(note.clone()),
            )
        })
        .collect();
    let body = wire(&ops).to_string();
    assert!(body.len() > 30_000_000, "{} bytes", body.len());

    let reply = post(&app, body).await;

    assert_eq!(reply.status, StatusCode::OK);
}

#[tokio::test]
async fn rejects_a_body_over_32_mib() {
    let (app, _) = app().await;
    let padding = " ".repeat(32 * 1024 * 1024);

    let reply = post(&app, format!("[]{padding}")).await;

    assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(reply.error_code(), json!("too_large"));
}
