-- v56 → v57: provider custom headers.
--
-- `headers_json` lands on both provider tables: the connection-level map is
-- the per-endpoint header set (routing/attribution headers a gated gateway
-- needs — `User-Agent`, `X-Title`, `HTTP-Referer`, tenant headers), and the
-- profile-level map covers inline providers with no connection. Values are
-- literal strings; auth/encoding headers stay harness-managed and always win
-- over configured entries.
--
-- Additive columns with the empty-map default; existing rows are untouched.

ALTER TABLE provider_connections
    ADD COLUMN headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json));

ALTER TABLE provider_profiles
    ADD COLUMN headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json));
