-- Schema v3. kv_keys remains the common TTL and deletion index. Each payload
-- has one physical home. Compatibility views do not materialize any copies.
CREATE TABLE auth_sessions (
    key TEXT PRIMARY KEY REFERENCES kv_keys(key) ON DELETE CASCADE,
    value TEXT NOT NULL,
    session_id TEXT GENERATED ALWAYS AS (substr(key,length('fn_knock:session:')+1)) STORED UNIQUE,
    ip TEXT,
    credential TEXT GENERATED ALWAYS AS (CASE WHEN json_valid(value) THEN json_extract(value,'$.credentialId') END) STORED,
    revision INTEGER NOT NULL DEFAULT 1
);
CREATE INDEX auth_sessions_ip ON auth_sessions(ip,session_id);
CREATE INDEX auth_sessions_credential ON auth_sessions(credential);
CREATE TABLE auth_bindings (
    key TEXT PRIMARY KEY REFERENCES kv_keys(key) ON DELETE CASCADE,
    value TEXT NOT NULL,
    owner TEXT GENERATED ALWAYS AS (CASE WHEN json_valid(value) THEN json_extract(value,'$.ownerSessionId') END) STORED
);
CREATE INDEX auth_bindings_owner ON auth_bindings(owner);
CREATE TABLE auth_grant_owners (
    key TEXT PRIMARY KEY REFERENCES kv_keys(key) ON DELETE CASCADE,
    value TEXT NOT NULL
);
CREATE INDEX auth_grants_by_session ON auth_grant_owners(value);
CREATE TABLE auth_session_events (
    key TEXT PRIMARY KEY REFERENCES kv_keys(key) ON DELETE CASCADE,
    value TEXT NOT NULL
);
CREATE TABLE auth_session_ips (
    key TEXT NOT NULL REFERENCES kv_keys(key) ON DELETE CASCADE,
    field TEXT NOT NULL,
    value TEXT NOT NULL,
    session_id TEXT GENERATED ALWAYS AS (substr(key,length('fn_knock:auth_mobility:active_ip_details:')+1)) STORED,
    ip TEXT,
    last_seen INTEGER GENERATED ALWAYS AS (CASE WHEN json_valid(value) THEN json_extract(value,'$.lastSeenAt') END) STORED,
    PRIMARY KEY(key,field)
);
CREATE INDEX auth_ips_active ON auth_session_ips(ip,last_seen,session_id);
CREATE INDEX auth_session_recent ON auth_session_ips(session_id,last_seen);
CREATE TABLE auth_publish_state (
    id INTEGER PRIMARY KEY CHECK(id=1),
    desired INTEGER NOT NULL,
    applied INTEGER NOT NULL,
    cache_revision INTEGER NOT NULL DEFAULT 1,
    cache_ack INTEGER NOT NULL DEFAULT 0,
    throttle_ack INTEGER NOT NULL DEFAULT 0,
    firewall_ack INTEGER NOT NULL DEFAULT 0,
    trusted_ack INTEGER NOT NULL DEFAULT 0,
    CHECK(applied<=desired)
);
INSERT INTO auth_publish_state(id,desired,applied) VALUES(1,1,0);

DELETE FROM kv_keys WHERE key GLOB 'fn_knock:auth_mobility:session_mutation_lock:*';
INSERT INTO auth_sessions(key,value) SELECT key,value FROM kv_strings WHERE key GLOB 'fn_knock:session:*';
INSERT INTO auth_bindings(key,value) SELECT key,value FROM kv_strings WHERE key GLOB 'fn_knock:auth_mobility:binding:*';
INSERT INTO auth_grant_owners SELECT key,value FROM kv_strings WHERE key GLOB 'fn_knock:auth_mobility:whitelist:*:session';
INSERT INTO auth_session_events SELECT key,value FROM kv_strings WHERE key GLOB 'fn_knock:auth_mobility:timeline:*' OR key GLOB 'fn_knock:auth_mobility:summary:*';
INSERT INTO auth_session_ips(key,field,value) SELECT key,field,value FROM kv_hash WHERE key GLOB 'fn_knock:auth_mobility:active_ip_details:*';
DELETE FROM kv_strings WHERE key IN (SELECT key FROM auth_sessions UNION ALL SELECT key FROM auth_bindings UNION ALL SELECT key FROM auth_grant_owners UNION ALL SELECT key FROM auth_session_events);
DELETE FROM kv_hash WHERE key GLOB 'fn_knock:auth_mobility:active_ip_details:*';

CREATE VIEW runtime_strings AS SELECT key,value FROM kv_strings
 UNION ALL SELECT key,value FROM auth_sessions
 UNION ALL SELECT key,value FROM auth_bindings
 UNION ALL SELECT key,value FROM auth_grant_owners
 UNION ALL SELECT key,value FROM auth_session_events;
CREATE VIEW runtime_hash AS SELECT key,field,value FROM kv_hash
 UNION ALL SELECT key,field,value FROM auth_session_ips;
CREATE TRIGGER auth_grant_create AFTER INSERT ON auth_session_ips BEGIN
 UPDATE auth_publish_state SET desired=desired+1 WHERE id=1;
END;
CREATE TRIGGER auth_record_create BEFORE INSERT ON kv_hash
WHEN NEW.key='fn_knock:whitelist:records' AND NOT EXISTS (
 SELECT 1 FROM kv_hash WHERE key=NEW.key AND field=NEW.field
) BEGIN
 UPDATE auth_publish_state SET desired=desired+1 WHERE id=1;
END;
CREATE TRIGGER auth_session_revoke AFTER DELETE ON auth_sessions BEGIN
 UPDATE auth_publish_state SET cache_revision=desired+1,desired=desired+1 WHERE id=1;
END;
CREATE TRIGGER auth_session_move AFTER UPDATE OF ip ON auth_sessions
WHEN OLD.ip IS NOT NEW.ip OR OLD.credential IS NOT NEW.credential OR
 CASE WHEN json_valid(OLD.value) AND json_valid(NEW.value) THEN
 json_extract(OLD.value,'$.accessScopes','$.subdomainAccess','$.grantType','$.postLoginIpGrantMode')
 IS NOT json_extract(NEW.value,'$.accessScopes','$.subdomainAccess','$.grantType','$.postLoginIpGrantMode')
 OR coalesce(json_extract(NEW.value,'$.expiresAt'),'~') < coalesce(json_extract(OLD.value,'$.expiresAt'),'~')
 ELSE 1 END BEGIN
 UPDATE auth_publish_state SET cache_revision=desired+1,desired=desired+1 WHERE id=1;
END;
CREATE TRIGGER auth_ip_expire AFTER DELETE ON auth_session_ips BEGIN
 UPDATE auth_publish_state SET cache_revision=desired+1,desired=desired+1 WHERE id=1;
END;
CREATE TRIGGER auth_record_revoke AFTER DELETE ON kv_hash
WHEN OLD.key='fn_knock:whitelist:records' BEGIN
 UPDATE auth_publish_state SET cache_revision=desired+1,desired=desired+1 WHERE id=1;
END;
CREATE TRIGGER auth_record_change BEFORE INSERT ON kv_hash
WHEN NEW.key='fn_knock:whitelist:records' AND EXISTS (
 SELECT 1 FROM kv_hash prev WHERE prev.key=NEW.key AND prev.field=NEW.field
 AND CASE WHEN json_valid(prev.value) AND json_valid(NEW.value) THEN
 json_extract(prev.value,'$.status','$.ip','$.targetType','$.resolvedTargets','$.source') IS NOT
 json_extract(NEW.value,'$.status','$.ip','$.targetType','$.resolvedTargets','$.source')
 OR coalesce(json_extract(NEW.value,'$.expireAt'),9223372036854775807)
 < coalesce(json_extract(prev.value,'$.expireAt'),9223372036854775807)
 ELSE 1 END
) BEGIN
 UPDATE auth_publish_state SET cache_revision=desired+1,desired=desired+1 WHERE id=1;
END;
DROP TABLE IF EXISTS mobility_session_aggregates;
DROP TABLE IF EXISTS mobility_orphan_bindings;
DROP TABLE IF EXISTS typed_mobility_schema_migrations;
