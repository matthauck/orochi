-- Persisted conditional-request cache (ETag + body) per forge, so restarts keep revalidating.
CREATE TABLE forge_etags (
    forge      TEXT NOT NULL,
    url        TEXT NOT NULL,
    etag       TEXT NOT NULL,
    body       TEXT NOT NULL,
    next       TEXT,
    rank       INTEGER NOT NULL,
    PRIMARY KEY (forge, url)
);
