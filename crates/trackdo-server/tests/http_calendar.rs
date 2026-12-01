mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};

use trackdo_core::date::Date;
use trackdo_core::hlc::{DeviceId, Hlc};
use trackdo_core::op::{Op, OpId};
use trackdo_core::task::{TaskChange, TaskId};
use trackdo_core::title::Title;
use trackdo_server::store::UserId;

use common::{CALENDAR_TOKEN, Reply, TOKEN, app, authorized, send};

async fn get(app: &axum::Router, uri: &str) -> Reply {
    send(app, Request::get(uri).body(Body::empty()).unwrap()).await
}

fn calendar_uri(token: &str) -> String {
    format!("/calendar.ics?token={token}")
}

#[tokio::test]
async fn serves_dated_tasks_as_a_calendar() {
    let (app, store) = app().await;
    let hlc = Hlc::new(1_000, 0, DeviceId(9));
    let due = TaskChange::Due(Some(Date::new(2026, 11, 2).unwrap()));
    store
        .append(
            UserId::DEFAULT,
            &[
                Op::task(
                    OpId(1),
                    TaskId(7),
                    hlc,
                    TaskChange::Title(Title::new("buy milk").unwrap()),
                ),
                Op::task(OpId(2), TaskId(7), hlc, due),
            ],
        )
        .await
        .unwrap();

    let reply = get(&app, &calendar_uri(CALENDAR_TOKEN)).await;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.headers["content-type"],
        "text/calendar; charset=utf-8"
    );
    let body = String::from_utf8(reply.body).unwrap();
    assert!(body.starts_with("BEGIN:VCALENDAR\r\n"), "{body}");
    assert!(
        body.contains("\r\nSUMMARY:buy milk\r\nDTSTART;VALUE=DATE:20261102\r\n"),
        "{body}"
    );
}

#[tokio::test]
async fn requires_a_calendar_token() {
    let (app, _) = app().await;

    for uri in [
        "/calendar.ics".to_owned(),
        calendar_uri("guess"),
        calendar_uri(TOKEN),
    ] {
        let reply = get(&app, &uri).await;

        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(reply.error_code(), "unauthorized");
    }
}

#[tokio::test]
async fn ignores_an_api_token_in_the_header() {
    let (app, _) = app().await;

    let reply = send(
        &app,
        authorized("GET", "/calendar.ics")
            .body(Body::empty())
            .unwrap(),
    )
    .await;

    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn calendar_tokens_cannot_use_the_api() {
    let (app, _) = app().await;
    let request = Request::get("/snapshot")
        .header("authorization", format!("Bearer {CALENDAR_TOKEN}"))
        .header("trackdo-protocol", "9")
        .body(Body::empty())
        .unwrap();

    let reply = send(&app, request).await;

    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
}
