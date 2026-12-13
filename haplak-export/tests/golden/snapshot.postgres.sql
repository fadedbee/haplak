-- (comment)
-- (comment)
\set ON_ERROR_STOP on
SET client_encoding = 'UTF8';
SET TIME ZONE 'UTC';
BEGIN;
CREATE TABLE "haplak_export" (
  k VARCHAR(255) NOT NULL PRIMARY KEY,
  v TEXT NOT NULL
);
-- (comment)
CREATE TABLE "account" (
  "id" NUMERIC(20,0) NOT NULL,
  "email" TEXT NOT NULL,
  "name" TEXT NOT NULL,
  "balance_pence" BIGINT NOT NULL,
  "tags" JSONB,
  "opened_at_ms" TIMESTAMPTZ NOT NULL,
  "note" TEXT,
  PRIMARY KEY ("id")
);
COPY "account" ("id", "email", "name", "balance_pence", "tags", "opened_at_ms", "note") FROM STDIN;
1	user1@example.org	User O'1	-150	["a\\tb","t1"]	2025-12-05 10:00:00.001000+00	\N
2	user2@example.org	User O'2	-50	["a\\tb","t2"]	2025-12-05 10:00:00.002000+00	line one\nline two \\ 2
3	user3@example.org	User O'3	50	["a\\tb","t3"]	2025-12-05 10:00:00.003000+00	\N
4	user4@example.org	User O'4	150	["a\\tb","t4"]	2025-12-05 10:00:00.004000+00	line one\nline two \\ 4
\.
CREATE UNIQUE INDEX IF NOT EXISTS "account__email" ON "account" ("email");
-- (comment)
CREATE TABLE "event" (
  "id" JSONB NOT NULL,
  "kind" TEXT NOT NULL,
  "at" TIMESTAMPTZ NOT NULL,
  "data" BYTEA NOT NULL,
  PRIMARY KEY ("id")
);
COPY "event" ("id", "kind", "at", "data") FROM STDIN;
["ev0",0]	login	2023-11-14 22:13:20.123000+00	\\x0000ff
["ev1",1]	login	2023-11-14 22:13:20.124000+00	\\x0001ff
["ev2",2]	login	2023-11-14 22:13:20.125000+00	\\x0002ff
\.
DELETE FROM "haplak_export" WHERE k IN ('cluster', 'next_slot', 'time', 'format', 'model:account', 'model:event');
INSERT INTO "haplak_export" (k, v) VALUES ('cluster', 'haplak'), ('next_slot', '2'), ('time', 'TIME'), ('format', 'haplak-export 1 postgres'), ('model:account', '1:c65072706ce701cd3fc315e2bf1e4c91a4b9e6676cfa46653d9e6c3c3ef45278'), ('model:event', '1:498cad160026579738198f228f4c90de02674aad67d0bd67705410be15096cbf');
COMMIT;
