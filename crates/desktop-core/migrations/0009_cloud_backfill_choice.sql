-- M6: the answer to the backfill question of the first connect (ADR 0047).
--
-- `From now on` changes no data, so the answer cannot be derived from the outbox or from
-- `session_sync`; without this column the desktop would ask again at every start. NULL: not
-- answered yet, the UI asks. A new pairing for another remote user makes a new account row, which
-- asks again; a new pairing with the same server keeps the answer.

ALTER TABLE cloud_accounts ADD COLUMN backfill_choice TEXT
    CHECK (backfill_choice IS NULL OR backfill_choice IN ('all', 'from_now', 'none'));
