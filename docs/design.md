# trackdo-server design

The server validates, orders, stores and broadcasts operations. Conflict
resolution (LWW), timer healing and the "one running timer" rule all live in
the clients through [trackdo-core](https://github.com/Syu-fu/trackdo-core).
The server never holds a `Replica`; replaying the log to build a snapshot is
its only use of domain logic (`Task::apply` / `TimeEntry::apply` /
`Tag::apply` / `Folder::apply` / `Occurrence::apply`).

The wire format is `trackdo-protocol` v0.9.0 (`PROTOCOL_VERSION = 9`).
Subtask trees, cycle breaking, hidden deleted tags, the next occurrence of a
recurring task, the time spent per occurrence, the folder a subtask is listed
in, what pausing does to due dates, and how many occurrences were done,
skipped or missed are derived on the clients too; the server stores and
replays task, time entry, tag, folder and occurrence ops alike. Completing,
skipping, pausing and resuming a recurring task arrive as ordinary `due`,
`scheduled_at`, `status`, `occurrence_start` and `paused` writes, plus an
occurrence `resolution` write.

## Authentication

- Every endpoint except `GET /healthz` and `GET /calendar.ics` requires
  `Authorization: Bearer <token>`, including the event stream. Web clients read SSE through `fetch` streaming
  rather than `EventSource`, which cannot set headers.
- Tokens are static. `TRACKDO_TOKEN_HASHES` lists their SHA-256 digests (hex,
  comma-separated), typically one per device. Tokens are compared by digest in
  constant time and never stored in plain text.
- Clients never send a user id. Every token currently maps to the single
  default user (`users.id = 1`); the schema is already keyed by user so tokens
  can move to a table when more users are needed.
- Calendar tokens, listed by digest in `TRACKDO_CALENDAR_TOKEN_HASHES`, only
  read `GET /calendar.ics`. Calendar apps subscribe by URL and cannot send
  headers, so these tokens travel in the URL; keeping them apart means a
  leaked feed URL never grants writes. API tokens do not open the feed.
- Apps are configured with the server URL and a token.

## Protocol version

- Authenticated requests must send `Trackdo-Protocol: 9`. A missing or
  different value is rejected with `400 unsupported_protocol_version`.
  Authentication is checked first.
- Every response carries `Trackdo-Protocol: 9`, so a client can tell whether
  the app or the server needs updating.
- Only an exact match is accepted.

## Log identity

Each user's op log is served under a `log_id` (a UUID), which `GET /snapshot`
returns and every event id carries. Clients resume `GET /events` only within
the log they know; a position in another log is refused, so they resync.

- **A new random `log_id` at every server start.** It is not stored: restoring
  a backup restores the database, so a stored id would come back with the old
  log and the rollback would go unnoticed. Restoring always means a restart,
  so it is always caught without operator action.
- The id stays the same for the life of a process, so a snapshot and the
  events after it always agree. One id serves every user's log, since ids are
  only compared within one user's stream.
- **Cost:** after every restart each client fetches one snapshot. A replica
  re-sends nothing unless the log actually lost writes; if it did, the replica
  queues the missing writes again with their original HLCs
  (`Replica::apply_snapshot`, trackdo-core v0.3.0), and the server stores them
  like any other ops.

## API

### Errors

```json
{ "error": { "code": "task_mismatch", "message": "...", "op_id": "..." } }
```

`op_id` is present only when the error concerns a specific operation.

| Status | Code | When |
|---|---|---|
| 400 | `invalid_json` | Body is not a JSON array of `OpDto`, or not sent as `application/json` |
| 400 | `invalid_last_event_id` | `Last-Event-ID` is not `<log_id>:<seq>` |
| 400 | `unsupported_protocol_version` | `Trackdo-Protocol` missing or different |
| 401 | `unauthorized` | Token missing or unknown (with `WWW-Authenticate: Bearer`) |
| 409 | `task_mismatch` | A time entry op names a different task than the entry's first stored op |
| 410 | `resync_required` | `Last-Event-ID` names another log, or a seq ahead of this one |
| 413 | `too_large` | More than 500 ops, or a body larger than any 500 valid ops can be |
| 422 | `invalid_op` | `TryFrom<OpDto> for Op` failed, e.g. a non-canonical title |
| 500 | `internal` | Anything else; details are logged, not returned |

### `GET /healthz`

Unauthenticated. Returns `{"status":"ok","protocol_version":9}` so apps can
check the URL and compatibility before asking for a token.

### `POST /ops`

- Body: a JSON array of `OpDto`, at most 500 items. Clients split batches by
  count only: the body limit (about 30 MB) fits 500 ops whose notes are
  10,000 characters that each take six bytes in JSON (`\u0001`).
- The batch is atomic: if any op is invalid or mismatches its entry's task,
  nothing is stored and the error names the first offending `op_id`.
- Ops are deduplicated by `op_id` per user. Retransmitted ops are not stored
  again and are not re-checked, since they were validated when first stored.
- New ops get a per-user, strictly increasing `seq` in arrival order.
- Response: `200 {"accepted": [<op_id>, ...]}` listing every op of the
  request, retransmissions included. Clients pass it to
  `Replica::acknowledge`.

### `GET /events`

Server-sent events of every op after a position, in `seq` order.

- The position is the `Last-Event-ID` header, used both for the first
  connection and for reconnects. Without it the stream starts at the beginning
  of the log.
- One event per op: `id: <log_id>:<seq>` (`trackdo_protocol::event::EventId`),
  `event: op`, `data: <OpDto JSON>`. Clients pass each op with its `seq` to
  `Replica::apply_remote`; duplicates are harmless.
- A `:keepalive` comment line is sent every 15 seconds. No `retry:` field is sent;
  reconnecting with backoff is the client's job.
- When the stream cannot resume, the server answers `410 resync_required`
  before streaming. The client then fetches `GET /snapshot`, applies it, and
  reconnects from the snapshot's `log_id` and `seq`. This happens when
  `Last-Event-ID` names another log (the server restarted, perhaps from a
  backup) or a `seq` ahead of the newest one (the log lost ops).
- Delivery reads from the database only. The stream fetches up to 500 ops
  after the last one sent, and when caught up waits on a per-user notification
  that new ops were stored. It subscribes before reading, so no notification
  is missed, and since ops are never pushed through the channel there is no
  lag or gap between backlog and live delivery.
- Streams end on graceful shutdown so clients reconnect.

### `GET /snapshot`

Returns `SnapshotDto`: the log replayed in `seq` order with `Task::apply` /
`TimeEntry::apply` / `Tag::apply` / `Folder::apply` / `Occurrence::apply`,
with the log's `log_id` and `seq` set to the newest `seq` (`null` for an
empty log). Each kind of entity is ordered by id, occurrences by task and
date. It is computed on every request;
there is no cache.

### `GET /calendar.ics?token=<calendar token>`

The tasks as an iCalendar (RFC 5545) feed for calendar apps to subscribe
to, `text/calendar; charset=utf-8`. The token is a calendar token (see
Authentication); a missing or unknown one gets `401 unauthorized`. No
`Trackdo-Protocol` header is needed. It is rebuilt from the log on every
request.

- Calendar apps show events, not to-dos, so each dated task is a `VEVENT`
  with `UID` `<task id>@trackdo`, its title as `SUMMARY` and its note as
  `DESCRIPTION`. Events are `TRANSP:TRANSPARENT`, so tasks never block
  free/busy time.
- A recurring task with a due date is an all-day event on that date
  repeating with its rule (`RRULE`), its `COUNT` reduced to the occurrences
  left from that date. A rule counted from completion is written as is, so
  the calendar shows dates as if each occurrence were done on time.
- Otherwise a scheduled task is a timed event at `scheduled_at` (UTC) lasting
  its estimate, or 30 minutes without one, and a task with only a due date
  an all-day event.
- Done tasks stay, their summary starting with `✓`. Undated tasks, deleted
  tasks and tasks below a deleted one are left out (`Hierarchy::is_deleted`).

## Storage

SQLite in WAL mode through sqlx, using runtime queries (no compile-time
macros) and embedded migrations (`sqlx::migrate!`).

```sql
CREATE TABLE users (id INTEGER PRIMARY KEY);

CREATE TABLE ops (
  user_id     INTEGER NOT NULL REFERENCES users(id),
  seq         INTEGER NOT NULL,
  op_id       BLOB    NOT NULL,   -- UUID, 16 bytes
  hlc_wall_ms INTEGER NOT NULL,
  hlc_counter INTEGER NOT NULL,
  hlc_device  BLOB    NOT NULL,
  target      TEXT    NOT NULL,   -- 'task' | 'time_entry' | 'tag' | 'folder' | 'occurrence'
  task_id     BLOB,               -- task, time entry and occurrence ops
  entry_id    BLOB,               -- time entry ops
  tag_id      BLOB,               -- tag ops, and the tag of a task 'tag' op
  folder_id   BLOB,               -- folder ops
  occurrence_date TEXT,           -- occurrence ops: the date it was due, YYYY-MM-DD
  field       TEXT    NOT NULL,
  value_text  TEXT,               -- title, status, priority, note, due, tag and
                                  -- folder names and colors, folder position,
                                  -- recurrence rule, occurrence outcome
                                  -- ('done' | 'skipped'); NULL = cleared
  value_int   INTEGER,            -- times in ms (an occurrence's decision time too),
                                  -- estimates in minutes, flags as 0/1;
                                  -- NULL stop = running, NULL estimate = cleared
  value_id    BLOB,               -- parent, a task's folder; NULL = top level, none
  recurrence_start TEXT,          -- a recurrence's first occurrence, YYYY-MM-DD
  recurrence_basis TEXT,          -- 'due' | 'completion'
  PRIMARY KEY (user_id, seq),
  UNIQUE (user_id, op_id),
  CHECK (...)                     -- which id and value columns each target/field uses
) WITHOUT ROWID;

CREATE INDEX ops_entry ON ops (user_id, entry_id, seq) WHERE entry_id IS NOT NULL;
```

- `seq` is `MAX(seq) + 1` per user. Writes are serialized (`BEGIN IMMEDIATE`)
  so numbering never races.
- An entry's task is the `task_id` of its first stored op, looked up through
  `ops_entry`. Mismatches within a single batch are rejected too.
- `u64` values (HLC wall time, timestamps) are bit-cast to `i64`, which is
  lossless; SQL never orders by them. Occurrence starts are such timestamps,
  and estimates whole minutes from 1 to 60,000. Due dates and occurrence
  dates are stored as `YYYY-MM-DD`, tag and folder colors by their wire name (`red`, ...,
  `gray`), folder positions as their base-62 digits. A recurrence keeps its
  rule in canonical form in `value_text`; stopping it leaves all three
  columns `NULL`.
- The `CHECK` treats a `NULL` result as a failure, so a missing value never
  slips through a comparison.
- Rows are decoded back through the core types (`Title`, `Note`, `TagName`,
  `FolderName`, `Position`, `Date`, `Recurrence`, `Estimate`), and a stored
  value those would change or reject is reported as corrupt rather than
  served.
- Migrations `0002` (trackdo-core v0.4.0), `0003` (v0.5.0, tag colors),
  `0004` (v0.6.0, recurrences), `0005` (v0.7.0, estimates and occurrence
  starts), `0006` (v0.8.0, paused tasks and folders) and `0007` (v0.9.0,
  occurrence records) each rebuilt `ops`, since SQLite cannot change a
  `CHECK` in place, and copied every existing row unchanged. A build script rebuilds the server
  when a migration changes, as `sqlx::migrate!` embeds them.

### Not done (yet)

- **Log compaction.** An op is about 300 bytes, so the log stays small for
  personal use. When added, requests from before the compaction point get the
  same `410 resync_required`.

## Deployment and configuration

Exactly one instance with persistent storage: SQLite and the in-process
notification do not support more. Releases publish a container image to GHCR;
the hosting platform is not decided yet.

| Variable | Default | Meaning |
|---|---|---|
| `TRACKDO_LISTEN` | `127.0.0.1:8080` | Listen address (`0.0.0.0:8080` in containers) |
| `TRACKDO_DATABASE` | `trackdo.db` | SQLite file, created if missing |
| `TRACKDO_TOKEN_HASHES` | required | Comma-separated SHA-256 hex digests; startup fails if empty |
| `TRACKDO_CALENDAR_TOKEN_HASHES` | empty (feed answers 401) | Comma-separated SHA-256 hex digests of tokens that only read `GET /calendar.ics` |
| `TRACKDO_CORS_ORIGINS` | empty (no CORS) | Comma-separated origins allowed for web clients, exactly as browsers send them (`https://app.example`, no path) |
| `RUST_LOG` | `info` | Log filter |

Generate a token and its digest with:

```sh
TOKEN=$(openssl rand -base64 32)
printf %s "$TOKEN" | shasum -a 256
```
