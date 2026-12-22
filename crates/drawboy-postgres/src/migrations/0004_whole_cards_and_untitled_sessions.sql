-- The whole card a running turn waits on, in the place of its id and its kind: what an answer may
-- say depends on what the card asks. `json` keeps it as it was written. A card waiting now belongs
-- to a turn of a version that stops with this one.
ALTER TABLE drawboy_sessions
    DROP COLUMN parked_id,
    DROP COLUMN parked_kind,
    ADD COLUMN parked JSON;

-- A session whose first message gave no title has none: whoever draws it says so.
ALTER TABLE drawboy_sessions ALTER COLUMN title DROP NOT NULL;
