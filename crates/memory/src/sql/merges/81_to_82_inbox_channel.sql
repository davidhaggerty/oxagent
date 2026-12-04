-- v81 → v82: inbox items carry the sending client's channel so the followup
-- waiter's spawned run stays attributed (and visible) to the client that
-- queued the message. Nullable — items queued before the field existed read
-- as NULL and fall back to the REST channel at run time.
ALTER TABLE inbox_items ADD COLUMN channel TEXT;
