-- trackdo-core v0.9.0: occurrence records. SQLite cannot change a CHECK
-- constraint in place, so the table is rebuilt.
CREATE TABLE ops_v7 (
    user_id     INTEGER NOT NULL REFERENCES users (id),
    seq         INTEGER NOT NULL CHECK (seq > 0),
    op_id       BLOB    NOT NULL CHECK (length(op_id) = 16),
    hlc_wall_ms INTEGER NOT NULL,
    hlc_counter INTEGER NOT NULL CHECK (hlc_counter BETWEEN 0 AND 4294967295),
    hlc_device  BLOB    NOT NULL CHECK (length(hlc_device) = 16),
    target      TEXT    NOT NULL,
    -- The entity written: task_id for tasks, time entries and occurrences,
    -- entry_id for time entries, tag_id for tags and for a task's tag,
    -- folder_id for folders, occurrence_date with task_id for occurrences.
    task_id     BLOB             CHECK (length(task_id) = 16),
    entry_id    BLOB             CHECK (length(entry_id) = 16),
    tag_id      BLOB             CHECK (length(tag_id) = 16),
    folder_id   BLOB             CHECK (length(folder_id) = 16),
    occurrence_date TEXT,
    field       TEXT    NOT NULL,
    -- The value written. NULL clears due, scheduled_at, parent, a task's
    -- folder, an estimate and a tag's or folder's color, and a NULL
    -- stopped_at means the timer is running.
    value_text  TEXT,
    value_int   INTEGER,
    value_id    BLOB             CHECK (length(value_id) = 16),
    -- A task's recurrence: its rule goes into value_text, its first
    -- occurrence and basis here. All three NULL stop the repeating. An
    -- occurrence's resolution keeps its outcome in value_text and the time
    -- it was decided in value_int.
    recurrence_start TEXT,
    recurrence_basis TEXT,
    PRIMARY KEY (user_id, seq),
    UNIQUE (user_id, op_id),
    -- A NULL comparison would pass the check, so NULL counts as false.
    CHECK (coalesce(
        CASE target
            WHEN 'task' THEN task_id IS NOT NULL AND entry_id IS NULL AND folder_id IS NULL
                AND occurrence_date IS NULL
                AND (tag_id IS NOT NULL) = (field = 'tag')
                AND (value_id IS NULL OR field IN ('parent', 'folder'))
                AND (field = 'recurrence'
                    OR (recurrence_start IS NULL AND recurrence_basis IS NULL))
                AND CASE field
                    WHEN 'title' THEN value_text IS NOT NULL AND value_int IS NULL
                    WHEN 'status' THEN value_text IN ('todo', 'done') AND value_int IS NULL
                    WHEN 'deleted' THEN value_text IS NULL AND value_int IN (0, 1)
                    WHEN 'priority' THEN value_text IN ('none', 'low', 'medium', 'high')
                        AND value_int IS NULL
                    WHEN 'note' THEN value_text IS NOT NULL AND value_int IS NULL
                    WHEN 'due' THEN (value_text IS NULL OR date(value_text) IS value_text)
                        AND value_int IS NULL
                    WHEN 'scheduled_at' THEN value_text IS NULL
                    WHEN 'parent' THEN value_text IS NULL AND value_int IS NULL
                    WHEN 'tag' THEN value_text IS NULL AND value_int IN (0, 1)
                    WHEN 'recurrence' THEN value_int IS NULL AND (
                        (value_text IS NULL AND recurrence_start IS NULL
                            AND recurrence_basis IS NULL)
                        OR (value_text IS NOT NULL
                            AND date(recurrence_start) IS recurrence_start
                            AND recurrence_basis IN ('due', 'completion')))
                    WHEN 'estimate' THEN value_text IS NULL
                        AND (value_int IS NULL OR value_int BETWEEN 1 AND 60000)
                    WHEN 'occurrence_start' THEN value_text IS NULL AND value_int IS NOT NULL
                    WHEN 'paused' THEN value_text IS NULL AND value_int IN (0, 1)
                    WHEN 'folder' THEN value_text IS NULL AND value_int IS NULL
                    ELSE 0
                END
            WHEN 'time_entry' THEN task_id IS NOT NULL AND entry_id IS NOT NULL
                AND tag_id IS NULL AND folder_id IS NULL AND occurrence_date IS NULL
                AND value_id IS NULL AND value_text IS NULL
                AND recurrence_start IS NULL AND recurrence_basis IS NULL
                AND CASE field
                    WHEN 'started_at' THEN value_int IS NOT NULL
                    WHEN 'stopped_at' THEN 1
                    WHEN 'deleted' THEN value_int IN (0, 1)
                    ELSE 0
                END
            WHEN 'tag' THEN task_id IS NULL AND entry_id IS NULL AND tag_id IS NOT NULL
                AND folder_id IS NULL AND occurrence_date IS NULL AND value_id IS NULL
                AND recurrence_start IS NULL AND recurrence_basis IS NULL
                AND CASE field
                    WHEN 'name' THEN value_text IS NOT NULL AND value_int IS NULL
                    WHEN 'deleted' THEN value_text IS NULL AND value_int IN (0, 1)
                    WHEN 'color' THEN (value_text IS NULL OR value_text IN
                        ('red', 'orange', 'yellow', 'green', 'blue', 'purple', 'pink', 'gray'))
                        AND value_int IS NULL
                    ELSE 0
                END
            WHEN 'folder' THEN task_id IS NULL AND entry_id IS NULL AND tag_id IS NULL
                AND folder_id IS NOT NULL AND occurrence_date IS NULL AND value_id IS NULL
                AND recurrence_start IS NULL AND recurrence_basis IS NULL
                AND CASE field
                    WHEN 'name' THEN value_text IS NOT NULL AND value_int IS NULL
                    WHEN 'deleted' THEN value_text IS NULL AND value_int IN (0, 1)
                    WHEN 'color' THEN (value_text IS NULL OR value_text IN
                        ('red', 'orange', 'yellow', 'green', 'blue', 'purple', 'pink', 'gray'))
                        AND value_int IS NULL
                    WHEN 'position' THEN value_text IS NOT NULL AND value_int IS NULL
                    ELSE 0
                END
            WHEN 'occurrence' THEN task_id IS NOT NULL AND entry_id IS NULL AND tag_id IS NULL
                AND folder_id IS NULL AND occurrence_date IS NOT NULL
                AND date(occurrence_date) IS occurrence_date
                AND value_id IS NULL
                AND recurrence_start IS NULL AND recurrence_basis IS NULL
                AND CASE field
                    WHEN 'resolution' THEN value_text IN ('done', 'skipped')
                        AND value_int IS NOT NULL
                    ELSE 0
                END
            ELSE 0
        END,
        0
    ))
) WITHOUT ROWID;

INSERT INTO ops_v7 (user_id, seq, op_id, hlc_wall_ms, hlc_counter, hlc_device, target,
                    task_id, entry_id, tag_id, folder_id, field, value_text, value_int,
                    value_id, recurrence_start, recurrence_basis)
SELECT user_id, seq, op_id, hlc_wall_ms, hlc_counter, hlc_device, target,
       task_id, entry_id, tag_id, folder_id, field, value_text, value_int,
       value_id, recurrence_start, recurrence_basis
FROM ops;

DROP TABLE ops;
ALTER TABLE ops_v7 RENAME TO ops;

-- Finds the first stored op of a time entry, which fixes the entry's task.
CREATE INDEX ops_entry ON ops (user_id, entry_id, seq) WHERE entry_id IS NOT NULL;
