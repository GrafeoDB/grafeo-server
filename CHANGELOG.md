# Changelog

All notable changes to grafeo-server, the Grafeo graph database server (HTTP, GWP and Bolt).

## [0.6.6] - Unreleased

On grafeo 0.6.6.

### Fixed

- **SPARQL writes are in the audit log**: `--audit-data-changes` left out every SPARQL update and every graph store `PUT`, `POST` and `DELETE`, over all protocols. Each now has its line, without counts, as grafeo does not count triples; a SPARQL query that selects no variable (`SELECT *` over a pattern without one) gets a line too.
- **Upserts read tagged values**: a row with `{"$date": "2026-12-01"}`, or another tag that query parameters have, stored a map without an error, so a filter on the date found nothing. It is now the date; rows stored as maps before stay maps until they are written again.
- **A path over Bolt keeps the direction of its relationships**: one that the path walks from its end to its start arrived with its two nodes swapped. HTTP and GWP were right.
- **The disk figure holds the database only**: `GET /admin/{db}/stats` and the GWP graph statistics also counted the copy that an upgrade or a restore keeps beside the database, so a database looked about twice as large after the upgrade to 0.6.4. They now give what `GET /db/{name}/stats` gives: the file and its WAL.

## [0.6.5] - 2027-01-02

On grafeo 0.6.5, a correctness release: many queries that returned wrong rows, or changed the wrong data without an error, now give the right result or a clear error. A query that ran on 0.6.4 can therefore fail or return something else; see [Upgrading to 0.6](https://docs.grafeo.dev/get-started/upgrading/0.6/).

### Added

- **The Docker images carry their licences**: `/usr/share/doc/grafeo-server/` holds `LICENSE`, `NOTICE`, `LICENSE-UNICODE` and `LICENSE-THIRD-PARTY`, with the licence and notice texts of the Rust crates and the standard library the server is built from. Up to 0.6.4 the images had none of them.

### Changed

- **grafeo 0.6.5**: names in subqueries and sort keys are checked, a null in a `MERGE` pattern is an error, and so is a `CAST` of text that gives no date, time or datetime. Over HTTP these answer 400 `bad_request`.
- **An offset with seconds is written in full over HTTP**: `{"$time": "12:34:56+02:05:59"}`, where the seconds were left out, and a parameter in that form is the time. The same holds for `$zoned_datetime`.
- **The graph store holds documents to the grammar of Turtle and N-Triples**: a statement without its final `.`, an `@prefix` without its `:` or `.`, an unknown escape such as `\x` and a language tag such as `@en--` were accepted and now answer 400, so an upload that worked on 0.6.4 can fail. For now, a Turtle statement that starts with a prefix whose name begins with `base` or `prefix`, such as `base:`, is refused too.
- **The length of a statement has a limit**: one with more than 524,288 opening brackets (`(`, `[` and `{`), or a Cypher statement with more than 104,857 comparisons, is refused (over HTTP with 400 `bad_request`) and can be split or take its values as parameters. The same holds for graph store documents and schema files, and a `CREATE PROCEDURE` may have 819 brackets.
- **A SHACL path that refers to itself is refused**: the validation answers 400 `bad_request`.

### Fixed

- **A graph store write that fails leaves the graph as it was**: a `PUT` with a document that does not parse answered an error after it had deleted the graph. The document is now read first, and the old triples go and the new ones come in one transaction; the same holds for a `POST` that makes a graph. Replacing a graph now needs memory for the old and the new triples at the same time, which matters only near the memory limit.
- **Documents written into the graph store at the same time no longer mix**: two `PUT`s into a graph without triples both stayed in it. `PUT` and `POST` requests to one database's graph store now take turns, each within its own timeout; a `DELETE` during one of them can answer 409.
- **The `Location` of a graph that a `POST` made can be opened**: it started with `/api`, a path the server does not have.
- **External access also holds for a stored procedure replaced while a statement runs**: without `--allow-external-access`, one that another session made to read or write files in the meantime is refused with `42501`, and the statement's writes are undone (grafeo 0.6.5).
- **An offset with seconds keeps its instant over GWP**: GWP has whole minutes in an offset, so the seconds were dropped and `12:34:56+02:05:59` arrived 59 seconds off. They now go into the local time: `12:33:57+02:05`.
- **A duration that GWP cannot hold is refused**: GWP counts days and time in 64-bit nanoseconds, so a result whose days and time together pass that limit (between 106,751 and 106,752 days) arrived as another duration, often a negative one. The statement now fails with `22000` and names the column; what it wrote outside a transaction stays.
- **A GWP parameter that grafeo cannot represent is refused**: a `LocalDateTime` past the year 294247 reached the query as another moment, an unsigned integer past 2^63-1 as a negative number, and a zoned datetime, a node, an edge or a path inside a list or a record was left out without an error. The statement now fails with `22000` and names the parameter.

## [0.6.4] - 2026-12-21

Points and Studio release: on grafeo 0.6.4, points travel over HTTP, GWP and Bolt, a TIMESTAMP reads as a date and time on every protocol, and HTTP query responses list the statement's warnings; the Studio moves to @grafeo-db/ui 0.6.1, with the graph in 2D, 2.5D and 3D, located nodes on a map, a selection that expands and prunes what the graph shows, and typed query parameters. HTTP query parameters are now plain JSON with grafeo's tags, so a client that sent the engine's serde form (`{"Int64": 30}`) sends `30`; HTTP results write every value as grafeo's bindings do, so a client that read the TIMESTAMP text, `$datetime`, byte arrays, `{nodes, edges}` paths, the counters' `$value` or a SPARQL term as a plain value reads the tags listed under Changed. Over Bolt a statement without the `language` extra now runs as Cypher, a query timeout answers 504 where it answered 408, a database that 0.6.4 has written opens in 0.6.4 or later only (its 0.6.3 file stays beside it as `data.grafeo.pre-0.6.4`), queries that grafeo 0.6.4 refuses or answers differently are listed in its changelog, and a Studio behind a proxy that rewrites `Host` needs its public name in `--trusted-hosts` (see Security).

### Added

- **Points travel over HTTP, GWP and Bolt** (Experimental): over HTTP a point is `{"$point": {"crs": "wgs-84", "longitude": 4.9041, "latitude": 52.3676}}` (`height` in 3D, `x`, `y` and `z` for the Cartesian systems), as grafeo's bindings write it; GWP sends the same tagged record and Bolt its `Point2D` or `Point3D` structure with the SRID. Each protocol takes a point parameter in the same form; over HTTP `crs` is read without case, `srid` (4326, 4979, 7203, 9157) may stand in its place, and content that makes no point stays a map.
- **Point functions are in the default build**: the new `spatial` feature (in the default and `full` builds) turns on `point()`, `distance()` and `withinBBox()`.
- **HTTP query responses list their warnings**: `warnings` holds `{code, kind, message}` for each warning the statement raised, as grafeo gives them (GQLSTATUS class `01`, `kind` `deprecation` or `notice`), ordered by code, and is empty when there are none; also per statement in `/batch` and over the WebSocket.
- **The Studio loads compressed and from the browser's cache**: its files go out gzip-compressed, which takes its scripts and stylesheet to about a third of their size, each with an `etag`; the hashed files under `/studio/assets/` are cached for a year (`immutable`) and `index.html` is checked on every load (`no-cache`), so a reload of an unchanged Studio moves only a 304 for `index.html`.
- **The log says where the server listens**: the ready line reads `Grafeo Server ready at http://localhost:7474` with the address, the login (token, basic, both or none) and the Studio's URL.
- **`/health` says how logins are checked**: `auth.credentials` is true when the server checks credentials, `auth.basic` when it takes a user and password, and `auth.token_store` when it keeps API tokens (`/admin/tokens`); `backups` is true with `--backup-dir`.
- **The Studio asks for a token on a token-only server**: with `--auth-token` (or a token store) and no `--auth-user`, the Studio's pages load and a sign-in asks for an API token, checks it with the server and keeps it in the browser tab until the tab closes or Sign out, where the page was a JSON 401. A server with a user and password keeps the browser's login prompt.
- **The Studio draws the graph in 2D, 2.5D and 3D**: a switch on the graph picks the dimension (2.5D puts a type on a lower layer, drawn faint), and a Layout picker beside it offers Classic, Kosmeo, Tree, Radial, Layered and Circle, kept across a switch.
- **The Studio puts located nodes on a map**: nodes with a point property are drawn where they are, on a map in 2D and on a globe in 3D, with the other nodes laid out around them. Points show as coordinates (`52.3676, 4.9041`) and TIMESTAMP values as ISO 8601 text in UTC in the table and the inspector; the JSON view keeps the server's tags.
- **The Studio lists and sums up a selection**: click, Shift, Ctrl or Cmd+click, box select and lasso select (keys B and S) pick nodes on the graph; a bar over the graph counts them, a table in the results area lists them (sortable, filtered, with Download CSV), and the inspector sums them up by label, relationship type and numeric property. On a phone a selection leaves the graph in view, and Inspect in the graph's tools opens the inspector.
- **The Studio expands and prunes what the graph shows**: Expand adds the selected nodes' neighbours from the active database, and Keep only, Remove and Show neighbours only take nodes away without moving the rest; Undo takes the last change back. Query writes the selection as a GQL `MATCH` into the editor.
- **The graph has keys**: B, S, L (labels), F (fit) and Escape (clear the selection) work wherever focus is not in a field, and the shortcut help lists them with a switch that turns single-key shortcuts off.
- **The Studio takes typed query parameters**: rows under the editor give each `$name` a type (string, integer, float, boolean, null, point, timestamp or JSON) and a value, sent as `params`, with an integer past 2^53 kept to the digit. Each row takes one line on a wide screen, a point's coordinates too, and each tab and each saved query keeps its parameters.
- **On a phone a run folds the editor**: after Run, the editor and its parameters fold to one line with the query's start, the number of parameters and Run, and a tap on the line opens them again; a selection's table starts folded to its head. With a query, two parameters and a selection, the graph gets 696 px of a 390 by 844 screen, where it got 221 px.
- **Ctrl+Enter runs the query from anywhere in the Studio's workbench**: from a query tab, the results or the sidebar as from the editor, and a new tab puts the cursor in its editor.
- **The Studio shows a query's warnings**: above the results, each with its message and GQLSTATUS code (`01X02`).
- **The Studio ships its third-party notices**: `/studio/licenses/THIRD-PARTY.txt` holds the licence of each of the 35 packages its JavaScript is built from, written at build time beside the font licences.

### Changed

Requests that ran on 0.6.3 and now fail or answer differently.

- **Breaking: HTTP query parameters are plain JSON**: `params` values are read as grafeo's bindings read them, so `30` is an integer, an object is a map, and a tagged object (`{"$point": ...}`, `{"$timestamp_us": ...}`, `{"$date": ...}` and the others) is the value it stands for. 0.6.3 took only the engine's serde form (`{"Int64": 30}`), which is now an ordinary map.
- **Breaking: a zoned datetime is `$zoned_datetime` in HTTP results**: `{"$zoned_datetime": "2024-06-15T10:30:00+05:30"}`, the tag grafeo writes and HTTP parameters read, in place of `$datetime`.
- **Breaking: bytes are `$bytes` in HTTP results**: `{"$bytes": "AQID/w=="}`, their standard base64, in place of an array of numbers; a parameter in that form is bytes.
- **Breaking: a path is `$path` in HTTP results**: `{"$path": {"nodes": [...], "edges": [...]}}` in place of the bare `{nodes, edges}` object, which an ordinary map could not be told apart from. The Studio reads the new form.
- **Breaking: NaN and the infinities are `$float` in HTTP results**: `{"$float": "NaN"}`, `{"$float": "Infinity"}` and `{"$float": "-Infinity"}` in place of `null`; a parameter in that form is the float.
- **Breaking: an RDF term is `$term` in HTTP results**: `{"$term": {"type": "literal", "value": "Alix", "xml:lang": "en"}}`, the term form of SPARQL 1.1 Query Results JSON, in place of a plain value (`"Alix"`, `30`, an IRI's text); a parameter in that form is the term. The SPARQL protocol endpoint (`/db/{name}/sparql`) answers in the SPARQL results formats as before, unless asked for `application/json`.
- **Breaking: counters give the count per replica in HTTP results**: a G-Counter is `{"$gcounter": {"<replica>": <count>}}` and a PN-Counter `{"$pncounter": {"pos": {...}, "neg": {...}}}`, as grafeo writes them; the `$value` total is gone.
- **Breaking: Bolt runs Cypher unless told otherwise**: a statement without the `language` extra runs as Cypher, as Neo4j drivers expect, where it ran as GQL; a GQL-only statement (`INSERT`, a GQL decimal) needs the extra `language: "gql"`, and `RETURN 1.50` reaches the driver as the float 1.5. HTTP `/query` and GWP keep GQL.
- **Breaking: a query timeout is a 504**: a query, a transaction statement or a `/batch` past `--query-timeout` (or its `timeout_ms`) answers 504 `timeout`, where it answered 408, which a browser resends: one Studio run ran up to five times.
- **A new database is persistent on a server with a data directory**: `/system/resources` gives `Persistent` with the write-ahead log on as the defaults there, so the Studio's New database dialog makes a persistent database from a name alone, where it made one in memory that a restart lost; In memory stays a choice.
- **A stop rolls back open transactions at once**: on SIGTERM or Ctrl+C open transactions roll back straight away, and running requests and queries get `--shutdown-timeout` to finish, now 8 s (from 30), with a second more for the databases to close. `docker stop` ends within its 10 s, where an idle transaction or a running query held the server until the kill.
- **A new API token's `created_at` is in milliseconds**: `POST /admin/tokens` writes `2026-12-21T10:23:24.123Z`, as a backup's `created_at` reads, where it wrote nanoseconds and `+00:00`; both are RFC 3339, and tokens made before keep their value.

### Fixed

- **A TIMESTAMP reads as a date and time on every protocol**: HTTP sends `{"$timestamp_us": <integer>}`, the microseconds since the epoch as grafeo's bindings send it, and GWP and Bolt send their `LocalDateTime`, which each also takes as a parameter. All three sent Rust's debug text (`Timestamp(1705314600000000μs)`), which no client could read.
- **A query past its timeout stops**: on HTTP, GWP and Bolt the engine gets the deadline, so a timed-out query no longer runs on in the background and holds its transaction; a statement that waited for its transaction past the timeout no longer runs after its 504, and a `/batch` past it rolls back where it committed. `--query-timeout` now applies over GWP and Bolt, where statements ran to their end, and `--query-timeout 0` lifts the engine's own 30 s limit.
- **Cypher and SPARQL take their parameters**: `params` reach a Cypher or SPARQL statement on HTTP, GWP and Bolt, where they were dropped and `$x` failed or read null.
- **A write conflict rolls the whole transaction back**: after a statement in an HTTP or GWP transaction conflicts, later statements and `POST /tx/commit` answer 409 `conflict` (GWP `25I02`) and nothing of the transaction persists, where the commit kept the writes from before and after the conflict.
- **Zoned datetimes keep their instant over Bolt**: 10:30+05:30 reaches a driver as 05:00 UTC with offset +05:30, where drivers showed 16:00+05:30, and a zoned datetime parameter keeps its offset. A parameter grafeo cannot hold (a time zone other than UTC by name, a node, a date out of range) is refused with `Neo.ClientError.Request.Invalid` naming it, where it was dropped.
- **`neo4j://` works against a server bound to 0.0.0.0**: ROUTE answers with the address the driver connected to, where it advertised `0.0.0.0`, which no driver can reach (the Docker images bind there).
- **Startup says what is wrong**: `--tls-cert` on a build without TLS, an unknown `--log-level`, a `--host` that is neither an IP address nor `localhost`, a port in use and an unreadable certificate stop the server with a message, where they served plain HTTP, were ignored or panicked. A GWP or Bolt listener that fails stops the server too.
- **An empty variable counts as unset**: `GRAFEO_AUTH_TOKEN=` (as Compose forwards an unset value) no longer starts a server that refuses every request; with no other credential the exposure check refuses to start on 0.0.0.0. An empty `GRAFEO_*` variable no longer asks for its partner flag or fails to parse (`GRAFEO_AUTH_PASSWORD=` alone asked for `--auth-user`, `GRAFEO_PORT=` was no number).
- **The Docker images keep their settings when given arguments**: host, port and data directory are `GRAFEO_HOST`, `GRAFEO_PORT` and `GRAFEO_DATA_DIR` in the image, where its `CMD` passed them, so `docker run grafeo/grafeo-server --read-only` still listens on 0.0.0.0 and keeps `/data`. The healthcheck follows `GRAFEO_PORT` and HTTPS, and the GWP and Bolt images check their port.
- **`--max-body-size 0` is the 2 MB default**: as its help says, where it refused every request body.
- **`POST /db` reads a type and a mode as responses write them**: `"storage_mode": "persistent"` and `"database_type": "rdf"` work, where only `Persistent` and `Rdf` did and the lowercase got a 422.
- **`/ready` needs no token**: a Kubernetes readiness probe sends none, as for `/health`.
- **The default database's `database_type` is `lpg`**: in lowercase, as for every other database, where the database opened at startup said `LPG`.
- **A new database keeps off the copy 0.6.3 opens**: `POST /db` refuses a name whose directory holds `data.grafeo.pre-0.6.4`, which may be the only copy an older server can open.
- **The server stops cleanly on SIGTERM**: `docker stop` and Kubernetes send SIGTERM, which the server ignored as a container's PID 1, so each stop waited out the grace period and ended in a kill, with WAL recovery at the next start. It now shuts down as on Ctrl+C, and a TLS server also closes its open HTTP transactions first, as a plain one does.
- **A search error keeps its status**: `/search/vector`, `/search/text` and `/search/hybrid` answered every engine error with a 400, and GWP's search calls every error with `NOT_FOUND`; an engine error now answers as it does for a query (503 on a database that is being restored, 500 for an internal error), and over GWP with the matching gRPC status (`UNAVAILABLE`, `INTERNAL`, `INVALID_ARGUMENT`).
- **A timeout and an unavailable database have their own codes on GWP and Bolt**: over GWP a statement or a commit on a database that is closed or being restored fails with GQLSTATUS `08I01` (gRPC `UNAVAILABLE`) and a timeout with `25I03` (gRPC `DEADLINE_EXCEEDED`), where both were `42001` or a plain transaction error; over Bolt a timeout is `Neo.ClientError.Transaction.TransactionTimedOut`, where it was `Neo.ClientError.Statement.SyntaxError`.
- **Bolt 5.7 drivers see the right GQLSTATUS**: the server now speaks Bolt 5.6 and 5.7 and sends a FAILURE's `gql_status`, so a Bolt 5.7 driver (the Python driver 6.x) shows `42001` for a syntax error, `25N11` for a write conflict and `08N09` for an unavailable database, where it showed `50N42` for every error.
- **Swagger UI opens on a server with credentials**: `/api/docs` and `/api/openapi.json` need no credentials, and the OpenAPI document names a `bearer` scheme (and `basic` with a Basic login) for Swagger UI's Authorize button, where a token-only server answered the page with a JSON 401.
- **A backup downloads behind a token and in WebKit**: the Studio's Download fetches the file with its API headers, where a plain link carried no token and failed in WebKit behind a Basic login (`Unauthorized`).
- **Query tabs keep their text**: the first tab's text survives a reload in a new browser profile, and tab texts and parameters are kept with the tab names, so a browser restart keeps them too.
- **The Studio's database list follows changes made elsewhere**: the list and counts load again when the Studio's window or tab comes back into view and when the Databases page opens.
- **The Studio asks only for what is there**: a database page asks for backups only on a server with `--backup-dir`, and a deleted database is not asked for, so the browser console shows no 400 or 404 the user did not cause.
- **A failed query shows its error once**: in the graph area, with a syntax error's `^^^` under the text it marks; the status bar says `Query failed` and the results panel that the query returned nothing, where all three showed the whole message.
- **A write without rows says what it changed**: the graph area reads "Created 2 nodes and 1 relationship.", where it said the result had no nodes and pointed at an empty table; a read without rows says it returned none.
- **Examples and start queries follow the language**: a Studio example opens in the tab's language where it has a version (GQL, Cypher, SPARQL), and an RDF database opens on SPARQL.
- **A saved query opens under its name**: opening one names its tab, and the Save dialog starts with the tab's name.
- **The Studio's dark theme draws dark scrollbars**: it sets `color-scheme` for each theme.
- **A missing Studio file is a 404**: `/studio/nonexistent.js` answers 404, where it answered 200 with `index.html`; the Studio's own routes keep the page.
- **The Studio says what did not load, and why**: the New database dialog says when the server's options did not load, where it offered LPG and RDF in memory without a word; the Databases page names a database whose sizes failed, and the sidebar gives the reason the database list or the schema did not load. On a database's page a storage tiers failure is an alert and a refused write-ahead log a note, where the first read as a status and the second as part of the failure alert.
- **The Studio shows a result integer past 2^53 to the digit**: the table, the JSON view, Copy CSV and Copy JSON give `9007199254740993`, where they rounded it to `9007199254740992`.
- **The Studio's favicon is 2.9 KB**: a 32 px PNG, in place of the 126 KB one.
- **The Studio asks for API tokens only where the server keeps them**: it reads `/health`'s `auth.token_store`, so on a server without credentials or a token store the browser console no longer shows a 400 for `GET /admin/tokens` on every load.

### Security

- **A browser page's write needs a trusted `Origin` host**: where a write or WebSocket from the server's own page needs a trusted `Host` (a server without credentials, or a Basic login), the host in its `Origin` must be trusted too (loopback, `--host`, an IP address or a `--trusted-hosts` name), unless `--cors-origins` lists the origin. Behind a proxy that rewrites `Host` to a trusted name, add the public name to `--trusted-hosts`; such a proxy let a DNS-rebinding page write under its own name.
- **HTTPS prefers a post-quantum key exchange**: with `--tls-cert` and `--tls-key` the HTTP listener runs on rustls's aws-lc-rs provider and offers the hybrid `X25519MLKEM768` first, where it ran on ring, which rustls 0.23.48 deprecated for lacking post-quantum algorithms. A client without ML-KEM gets a classical key exchange, as before.
- **A request can shorten the query timeout, not lift it**: a `timeout_ms` longer than `--query-timeout` runs under the server's timeout, and `timeout_ms: 0` is the server's timeout, where both let any client run a query past the operator's limit.
- **`--help` keeps secrets out**: it no longer shows the values of `GRAFEO_AUTH_TOKEN` and `GRAFEO_AUTH_PASSWORD` from the environment.
- **A server without credentials refuses a request that names no host**: an HTTP/1.0 request with neither `Host` nor an authority gets 403 `untrusted_host` (`/health` and `/ready` aside), and the Studio's pages answer only on trusted names, as the API does. Both were answered under any name.

### Dependencies

- **grafeo-engine and grafeo-common 0.6.4** (pinned `=0.6.4`, from 0.6.3): points and query warnings; `||` with a value that is not a string raises `22G12`, a value where a pattern needs a node fails with `GRAFEO-Q002`, and a result larger than the query memory limit fails with `GRAFEO-S001`. See the engine's [0.6.4 changelog](https://github.com/GrafeoDB/grafeo/blob/main/CHANGELOG.md) for every change.
- **gwp 0.5.2** (requires `0.5.2`, from 0.5.0): GQLSTATUS `08I01` for an unavailable database and `25I03` for a timeout.
- **boltr 0.5.1** (requires `0.5.1`, from 0.4): Bolt 5.6 and 5.7, a FAILURE's `gql_status`, and Neo4j's status codes as constants; a PULL goes out in writes of up to 64 KiB, where each record was a write of its own.
- **@grafeo-db/ui 0.6.1** (Studio, from 0.2.1): the Studio's forms, selects and dialogs are the package's parts on UI SDK, its graphs are laid out by kosmeo 0.4 in place of ForceAtlas2, and a confirmation is an alert dialog that only its answer or Escape closes. `client/dist` grows from about 1 MB to 3.9 MB; kosmeo's WebAssembly layout engine (1.2 MB) loads only when a graph is drawn, and the 3D view (0.6 MB) only in 3D.
- **sysinfo 0.40 and rustls 0.23.49** (from 0.39 and 0.23.46), with the other dependencies updated: the Studio's build tools take cross-spawn 7.1.2 and minimatch 11.0.20, which closes 4 advisories in tools that never reach `client/dist`, and `cargo audit` finds no vulnerability.

## [0.6.3] - 2026-11-15

Listener, security and Studio release: next to HTTP, GWP and Bolt open only when asked for, remote statements no longer read or write files on the server, and the Studio is rebuilt in the Grafeo design. Anyone who connected over GWP to the standard image (`latest`) passes `--gwp` (or `GRAFEO_GWP=true`) and publishes port 7688; the full image starts both. A deployment that loads files by query (`LOAD CSV`, `grafeo.load_nodes_csv`) passes `--allow-external-access` and runs those statements as an admin; a server without credentials reached by a host name (a service name, a LAN name, a proxy) lists that name in `--trusted-hosts`, and so does a Basic-auth server whose Studio is opened by one.

### Added

- **Hybrid search takes `ef`** (#85): `/search/hybrid` and GWP's `HybridSearch` accept `ef`, the beam width of the vector half, as `/search/vector` does; without it the vector half runs at the index default as before. On a 3,000-node index built with a narrow beam, `ef` equal to the node count returns the exact nearest neighbours that the default beam misses.
- **The Studio explains a query**: Explain in the query toolbar shows the plan of a GQL or Cypher query in the Plan view.
- **Bolt login failures are audited with the client's IP**: a refused Bolt LOGON writes `auth_failure` with `source_ip`, as HTTP does. GWP's `auth_failure` still has none: gwp gives the server no peer address.

### Changed

- **The Studio is rebuilt in the Grafeo design**: the workbench (query tabs, editor, graph, inspector, results) and the Databases, database, API tokens and Saved queries pages share one look with the other Grafeo apps, dark or light, from phone to desktop width. Label colours and styles are set from the schema, legend or inspector and kept per database in the browser; saved queries, history and query tabs carry over.
- **The Studio's API tokens entry shows only where tokens are kept**: on a server that checks credentials and runs with `--data-dir` or `--token-store-path`; it showed on every build with authentication compiled in, where the page could only fail.
- **GWP and Bolt open next to HTTP only when asked for**: `--gwp` (`GRAFEO_GWP=true`) and `--bolt` (`GRAFEO_BOLT=true`) start them; a build with `http` opened every listener compiled in, so the standard image served GWP on 7688 without its docs or Dockerfile saying so. Builds without `http` (the gwp and bolt images) still serve their protocol on their own.
- **Concurrent MERGEs of one pattern create it once**: with grafeo 0.6.3 the second of two open transactions that MERGE the same new pattern fails with a retryable conflict (HTTP 409 `conflict`, GWP GQLSTATUS 40001, Bolt `Neo.TransientError.Transaction.Outdated`) instead of creating a duplicate, and a MERGE that only matches no longer conflicts. SPARQL transactions that change one triple, one of them by deleting it, conflict the same way; the client retries the statement or the transaction.
- **Minimum Rust 1.100**: building from source needs Rust 1.100.0 (was 1.99.0); the Docker images build on `rust:1.100-slim`.
- **A failed `/batch` statement answers with its own status**: a refused statement is a 403, with the statement's index in the detail, and a statement that times out a 408; both were 400s. Conflicts (409) and unavailable databases (503) answer as before.
- **A server without credentials answers only on trusted host names**: a request whose `Host` is not loopback, `--host`, a `--trusted-hosts` entry or an IP address gets 403 `untrusted_host`, so a DNS-rebinding page can't read the server under its own name (`/health` and `/ready` answer on any). Every client of such a server is affected, browsers or not: add the name clients use to `--trusted-hosts`: a service or container name, a LAN or mDNS host name, or the name a proxy puts in `Host` (the public name when it keeps `Host`, the upstream name when it rewrites it) (`GRAFEO_TRUSTED_HOSTS`).
- **A Basic-auth server offers its login only on trusted host names**: the Studio's login prompt, and writes from browser pages with a Basic login, are taken on loopback, `--host`, an IP address or a `--trusted-hosts` name; under another name the browser gets no prompt, and the 401 or the 403 `untrusted_host` says to add the name to `--trusted-hosts`. Token-only servers, and requests with a bearer token or API key, are unaffected.
- **The ready line names the bound address**: `Grafeo Server ready` logs the address the server listens on, so `--port 0` shows the port it got.

### Fixed

- **Browser writes pass behind an HTTP/2 proxy**: a request without a `Host` header (HTTP/2 names its host in `:authority`, as a proxy speaking h2c to the server sends it) was refused as cross-site, even on a trusted name; the check now reads the same host as the rest of the server.
- **The Studio says how to fix a refusal for its address**: an `untrusted_host` or `cross_site_request` refusal, and a login not offered on the name the Studio was opened by, showed as "No access" or "Not signed in"; the Studio now shows the server's message, which names `--trusted-hosts` or `--cors-origins`.
- **A constraint violation outside a statement is a 400**: one the engine reports at commit or from a direct call (`/tx/commit`, a `/batch` commit, GWP and Bolt commits) was an internal error, a 500 with the detail hidden over HTTP; it is now a bad request with its message.
- **`--cors-origins` is checked at startup**: `*` next to other origins, or an origin with control characters, stops the server with an error that names the flag; `'https://a.example,*'` panicked while the CORS layer was built.
- **A database's page starts afresh for each database**: a notice, a typed epoch or a running restore no longer carries over to the next database's page.
- **The Studio behind Basic auth loads its data wherever it is opened** (#90): opened at `/studio/` (a bookmark, a restored tab), it showed no databases, because the browser's login covered only `/studio/` and the Studio's API calls got a 401 it could not answer. An API 401 now carries the Studio's Basic challenge for the Studio's own requests when Basic auth is configured, also on a plain-HTTP address where browsers send no fetch metadata, and a refused request shows "Not signed in" or "No access" instead of zeros.
- **`docker-compose.yml` pulls `grafeo/grafeo-server`**: it named `grafeodb/grafeo-server`, which does not exist on Docker Hub.
- **A Bolt round trip takes under a millisecond again**: boltr sets `TCP_NODELAY` on accepted sockets, so a RUN or PULL no longer waits about 40 ms for the client's delayed ACK.
- **A schema name is always one name**: the schema routes (`POST /db/{name}/schemas`, `DELETE /db/{name}/schemas/{schema}`) and GWP's schema calls wrote the name into the statement unquoted, so a name with a space or a backtick failed as a syntax error and a crafted one ended in a 500. Names are now quoted; spaces, backticks and keywords stay part of the name.
- **The Studio writes when opened by IP address**: on a LAN address that was neither loopback nor `--host`, its queries and actions got 403 `cross_site_request` since 0.6.2; an IP address in `Host` is now trusted, since a DNS-rebinding page always carries a name.
- **The Studio opens on a plain-HTTP address other than localhost**: reached over HTTP by a LAN address or a host name, it showed a blank page.
- **A token-only server no longer offers a Basic login on the Studio page**: the page still answers 401, now without a user name and password prompt that could never get through.
- **The Studio draws paths and the graph inside lists and maps**: a returned path (`RETURN p`) or a `collect(n)` showed in the table only.
- **The Studio keeps the active database's sidebar current**: a write shows in the schema and the node and edge counts without a reload.
- **GWP reports a permission refusal as GQLSTATUS 42501**: it was 42001 (syntax error), so a client could not tell a refused statement from a mistake in it.

### Security

- **Remote statements cannot reach outside the database by default**: `LOAD CSV`, `grafeo.load_nodes_csv` and the other import and export procedures read any file the server process could, for every client of an unauthenticated server and every admin token; they are now refused over every transport (HTTP 403, GWP 42501, Bolt `Neo.ClientError.Security.Forbidden`). `--allow-external-access` (`GRAFEO_ALLOW_EXTERNAL_ACCESS`) lets admin identities run them again, also on a read-only server or a replica (reads only); read-only and read-write tokens never can, and the refusal names the flag.
- **A SPARQL update sent by GET is refused**: `GET /db/{name}/sparql?query=` ran updates too, so a page on any site could write through a browser that held the Studio's Basic login, with an image or a link; a GET now runs read-only and an update answers 403. Updates are sent with `POST /db/{name}/sparql`.
- **Other sites can't frame the Studio**: Studio pages send `X-Frame-Options: DENY` and `Content-Security-Policy: frame-ancestors 'none'`, as the API's routes do; a framing page could steer the Studio's clicks while it runs with the browser's login.
- **A graph store IRI can't add statement text**: a `?graph=` value with a space or any of `` <>"{}|^`\ `` is refused with 400 before a statement runs, and graph store reads run read-only.
- **A DNS-rebinding page can't reach a server without credentials**: such a server answers only on trusted host names (see Changed); it answered on any name, so a page on another site could read its databases, and before 0.6.2 also write, through a name of its own.
- **A DNS-rebinding page can't write from a browser without fetch metadata**: the trusted-host check that 0.6.2 applies to `Sec-Fetch-Site: same-origin` now also applies when the header is missing, which is every browser on plain HTTP to a host name, and Safari 16.3 and older.
- **A DNS-rebinding page gets no login prompt**: a Basic-auth server sent its login challenge under any host name, so a page under a name of its own could show the server's prompt and keep a login typed there; the challenge is now sent only on trusted names.
- **`--cors-origins '*'` no longer lets other sites write with a cached login**: with `*`, a write from another origin passes only on a server with credentials and only with a bearer token or `X-API-Key` the page sends itself; a Basic login the browser cached, no credential, or any write to a server without credentials gets 403 `cross_site_request`, and the WebSocket needs a listed origin. Listed origins are unchanged.

### Dependencies

- **grafeo-engine and grafeo-common 0.6.3** (pinned `=0.6.3`, from 0.6.2): `hybrid_search_with` carries the `ef` above; see the engine's [0.6.3 changelog](https://github.com/GrafeoDB/grafeo/blob/main/CHANGELOG.md) for every fix.
- **gwp 0.5.0** (from 0.4.0): `ef` on `HybridSearchRequest`.
- **boltr 0.4.0** (from 0.3.0): the `TCP_NODELAY` fix (0.3.1) and the LOGON peer address for the audit log.
- **@grafeo-db/ui 0.2.1** (new): the shared Grafeo parts the Studio is built from; its graph view, query editor and table replace the Studio's own (Sigma, graphology and CodeMirror now come with it). It brings the Instrument Sans and JetBrains Mono fonts (SIL OFL 1.1), served with the Studio with their licence texts under `/studio/licenses/`; the Studio requests nothing from other sites.
- **Rust and Studio dependencies refreshed within their ranges**: 70 crates and 38 npm packages; `npm audit` reports no vulnerabilities.

## [0.6.2] - 2026-11-08

Security release: a page on another site can no longer write through the HTTP API or open the WebSocket, a token reaches only the databases in its scope, and the server no longer starts exposed without credentials. Breaking: the default `--host` is `127.0.0.1`, and the Docker images (on `0.0.0.0`) refuse to start without `GRAFEO_AUTH_TOKEN`, Basic credentials or `GRAFEO_ALLOW_UNAUTHENTICATED=true`. A read-write token that created or deleted databases, and a database-scoped admin token that managed tokens, now gets a 403. Lockstep with grafeo 0.6.2.

### Added

- **An opt-in audit log** (#84): `--audit` (`GRAFEO_AUDIT=true`) writes one JSON line per security-relevant event — failed authentication with the source IP (`auth_failure`), refused requests with the reason (`access_denied`), refused cross-site writes (`cross_site_refused`), token created/revoked (name and id) and database created/deleted with the acting token's name, over HTTP, GWP and Bolt. Dropped events (writer behind) are counted and exposed as `grafeo_audit_events_dropped_total` on `/metrics`, and the writer is flushed and joined at shutdown. `--audit-log-file` (`GRAFEO_AUDIT_LOG_FILE`) writes to a file instead of stdout, created owner-only (0600 on Unix) and rotated at `--audit-max-size-mb` (default 100 MiB, keeping `--audit-keep` files, default 5; 0 truncates the active file). `--audit-data-changes` (`GRAFEO_AUDIT_DATA_CHANGES`, requires `--audit`) additionally records every write statement that changed data (`data_change` with the database, transport, actor and counters) — auto-commit writes including ones that commit after the caller's timeout, and transaction writes at commit time, so rolled-back writes are never logged. Token plaintexts and passwords are never logged, but statement literals are recorded with `--audit-data-changes`. Writes go through a bounded channel to a dedicated writer thread, so a brute-force burst of `auth_failure` events never blocks a request worker (events are dropped and counted when the channel is full).

### Changed

Requests that ran on 0.6.1 and now fail or answer differently.

- **The server listens on `127.0.0.1` by default**: `--host` (`GRAFEO_HOST`) defaulted to `0.0.0.0`. Pass `--host 0.0.0.0` with credentials to serve other machines.
- **A non-loopback `--host` without credentials refuses to start**: the error names the ways out (`--auth-token`, or `--auth-user` and `--auth-password`; a loopback address; `--allow-unauthenticated`, `GRAFEO_ALLOW_UNAUTHENTICATED`). The Docker images listen on `0.0.0.0`, so `docker run` needs `GRAFEO_AUTH_TOKEN` or one of the others.
- **Creating and deleting a database needs an admin token** (#82): `POST /db` and `DELETE /db/{name}` refuse a read-write token with 403. A database-scoped admin token creates and deletes only the databases in its list.
- **Server-wide operations need an admin token with no database list**: token management (`/admin/tokens`), `GET /backups` and `GET /admin/replication` refuse an admin token limited to some databases. The bootstrap `--auth-token` and Basic auth have no list.
- **`/metrics` needs credentials when auth is on**: it answered anyone, with database names, node and edge totals and query counts. Send the token in the Prometheus scrape config, or pass `--public-metrics` (`GRAFEO_PUBLIC_METRICS`) to keep it open.
- **Bolt and GWP accept 1,000 sessions each by default**: `--bolt-max-sessions` and `--gwp-max-sessions` were unlimited (0), which still means unlimited when set.
- **A stored `force_disk` tier the build cannot spill is dropped on reopen**: engine 0.6.2 spills only the vector store (with `wal` + `vector-index`); a database created on 0.6.1 with `force_disk` on another section still opens after the upgrade, with that override mapped to `auto` and a warning logged. Creating one is refused with a 400 naming the required features.
- **X-Forwarded-For is honored only from a configured `--trusted-proxies` entry** (loopback is no longer trusted implicitly), and the rightmost untrusted entry is used, so a client behind a local proxy cannot forge its rate-limit bucket or the audit log's `source_ip`. Add `127.0.0.1` to `--trusted-proxies` to trust a local proxy.

### Fixed

- **`--read-only` on a data directory without a database exits cleanly** (#83): it panicked with exit code 101. It now says to start once without `--read-only` (or to point `--data-dir` at a directory with a database) and exits with code 2, creating nothing.
- **`--features owl-schema` builds on its own**: the OWL and RDFS loaders need SPARQL, which the feature now enables.
- **A refused cross-site request carries its `X-Request-Id`**: the request-id layer now wraps the cross-site check, so the 403 response has the header and the refusal log the `request_id`.
- **The CORS layer allows `PUT` and `PATCH`**, which the Graph Store and the cross-site rule already cover, so a listed origin's preflight no longer blocks them.
- **The replication test cluster publishes its ports on loopback only** (`127.0.0.1:17474:7474` etc.); the tests connect via localhost, and the services run unauthenticated.
- **`docker compose` forwards the Basic-auth pair too**: `GRAFEO_AUTH_USER`/`GRAFEO_AUTH_PASSWORD` are passed alongside `GRAFEO_AUTH_TOKEN` (unset values forward empty, which is not a credential); the README Docker examples that pass arguments now include `--host 0.0.0.0`, since arguments replace the image's `CMD`.

### Security

- **Pages on other sites can't write or open the WebSocket**: a POST, PUT, PATCH or DELETE, or a WebSocket upgrade, from a browser page of another origin is refused with 403 `cross_site_request` unless `--cors-origins` lists that origin; requests without `Origin` or `Sec-Fetch-Site` (non-browser clients) and same-origin pages such as Studio pass. Without `--cors-origins` the WebSocket checked no origin, so any page could read and write every database (with cached Basic credentials too), and a form POST of a SPARQL `update=` to `POST /db/{name}/sparql` ran.
- **Tokens reach only the databases in their scope**: the admin and backup routes, `/search/vector`, `/search/text`, `/search/hybrid` and a restore's `source_db` ignored a token's database list. Every route under `/db/{name}/` and `/admin/{db}/` is now authorized by one table before its body is read.
- **GWP admin and search calls act as their session**: with auth on, `AdminService` and `SearchService` answered any caller without a session, on any database. They now need a session, reach only the databases in its token's scope, and the admin calls need the admin role, as the HTTP admin routes do.
- **Every build and image can authenticate**: `auth` is a default feature, and the `gwp` and `bolt` images include it. The default binary and the `latest`, `gwp` and `bolt` images had no way to require credentials.
- **Schema files can't add statements of their own**: an OWL or RDFS literal holding a quote could end its `INSERT DATA` and add other triples to the new database. Literals are escaped, and an IRI, language tag or blank node label that SPARQL can't hold is refused with 400.
- **Backup names stay inside the backup directory**: a database or backup name such as `C:x` passed the check and, on Windows, made the backup path switch drive (admin routes only). A name must now be one plain file name.
- **A database-scoped admin token can't create unscoped tokens**: `POST /admin/tokens` let it mint an admin token for every database, and `GET /backups` showed it every database's backups.
- **`Sec-Fetch-Site: same-origin` needs a trusted `Host`**: a DNS-rebinding page sends that header with its own name in `Host`; the cross-site check now trusts it only when `Host` is one of `--trusted-hosts`, the `--host` value or loopback. An `Origin` without fetch metadata must also match the server's scheme, not just its authority.
- **A GWP read-only session can't create or drop schemas**: `create_schema_in`/`drop_schema_in` now check the calling session's scope and write role, as the HTTP schema routes do (`drop_schema` deletes the schema's data).
- **The database-scope check compares decoded path segments**: `/admin/%61/stats` acts on database `a`, and a token scoped to the literal `%61` can no longer reach it; the token-management table matches exactly `/admin/tokens` and `/admin/tokens/{id}` by method.
- **Empty credentials are not credentials**: `--auth-user '' --auth-password ''` no longer passes the exposure check (a Basic `:` header would have authenticated against it), and a corrupt `tokens.json` is a clean start-up error (exit 2), not a panic.

### Dependencies

- **grafeo-engine and grafeo-common 0.6.2** (from 0.6.1): see the engine's [0.6.2 changelog](https://github.com/GrafeoDB/grafeo/blob/main/CHANGELOG.md) for every fix.
- **gwp 0.4.0** (from 0.3.2): admin and search requests carry the session, and gwp refuses one without a session when the server authenticates sessions.

### Contributors

- Thanks to [DenisPchelincev](https://github.com/DenisPchelincev) for reporting that read-write tokens could create and delete databases ([#82](https://github.com/GrafeoDB/grafeo-server/issues/82)).

## [0.6.1] - 2026-11-02

Correctness release on engine 0.6.1: backups and restores survive a crash, SPARQL follows SPARQL 1.1 in `OPTIONAL`, `MINUS`, `BIND` and `FILTER EXISTS`, GQL quantified patterns follow ISO GQL, and the query timeout stops every query. Some statements that ran on 0.6.0 now fail with the engine (listed under Changed). A server on engine 0.6.0 can't open a database that has a named vector index.

### Changed

Requests that ran on 0.6.0 and now fail or answer differently.

- **The engine refuses more statements**: a `CAST` of text that is no number (`22018`) or to a type too small for the value (`22003`), a quantified GQL pattern of several edges without an upper bound or over 16 repetitions, an undeclared SPARQL prefix, a `BIND` to a variable in scope, `CREATE INDEX` with a name another index has, a procedure call with an unknown key or an extra argument, and `SERIALIZABLE`. `grafeo.pagerank({iterations: 20})` ignored the key (it is `max_iterations`), and `SERIALIZABLE` ran as snapshot isolation.
- **`POST /admin/{db}/snapshot` needs only `grafeo-file`**: it writes the checkpoint that `POST /admin/{db}/wal/checkpoint` writes, and a database without a file gets a 400 (it was a 500). After a commit that did not complete, a snapshot or a checkpoint is refused with a 503, where a snapshot wrote that commit's stamped part and a checkpoint gave a 500.
- **Backup errors name their cause**: an epoch restore from a directory without a manifest and an incremental backup without a full backup are a 400, and an incremental backup whose chain is broken is a 409 that asks for a new full backup. They were 500s.

### Deprecated

- **The `threads` database option does nothing**: the engine never sized a thread pool from it, so the server no longer passes it on; `POST /db` still takes it, refuses 0 and logs a warning, and the OpenAPI document marks it deprecated. `GET /db/{name}`, `GET /system/resources` and GWP still report it, and Studio no longer offers it.
- **The `async-storage` feature enables nothing**: the `full` tier no longer lists it, and `--features async-storage` builds still compile.

All are removed in 0.7.0.

### Security

- **pulldown-cmark 0.13.6** (from 0.13.4): fixes [RUSTSEC-2026-0414](https://rustsec.org/advisories/RUSTSEC-2026-0414.html), exponential event growth with `ENABLE_WIKILINKS`. It's a build dependency through `prost-build`; the server doesn't parse Markdown at run time.

### Dependencies

- **grafeo-engine 0.6.1** (pinned `=0.6.1`, from 0.6.0): every engine fix is in the [grafeo 0.6.1 changelog](https://github.com/GrafeoDB/grafeo/blob/main/CHANGELOG.md).

## [0.6.0] - 2026-10-24

Storage release on engine 0.6.0: a single-file database format that 0.5.x data directories migrate to on first start, writes after a compaction that survive a crash, exact decimals and clearer errors. Breaking: the first read-write start migrates every database and keeps the 0.5.x files next to it as `data.grafeo.pre-0.6` (and `.pre-0.6.wal`, or a `data.grafeo.pre-0.6/` directory); grafeo-server 0.5.x can't open a migrated database, so back up the data directory first ([Upgrading to 0.6](README.md#upgrading-to-06) has the way back). A write conflict is now a retryable 409, an unknown query language a 400 instead of running as GQL, and Bolt runs nothing for a connection that hasn't logged on.

### Added

- **Bolt messages have a configurable size limit**: `--bolt-max-message-size` (`GRAFEO_BOLT_MAX_MESSAGE_SIZE`) sets the largest Bolt message in bytes; 0 keeps the default of 16 MiB.
- **Bolt limits connections that haven't logged on**: `--bolt-max-unauthenticated-message-size` (`GRAFEO_BOLT_MAX_UNAUTHENTICATED_MESSAGE_SIZE`) caps messages before LOGON (0 keeps boltr's 64 KiB). `--bolt-handshake-timeout` (`GRAFEO_BOLT_HANDSHAKE_TIMEOUT`) gives a connection that many seconds to finish its handshake, HELLO and LOGON (default 30, 0 turns it off).
- **`POST /admin/{db}/compact` returns the engine's report**: `checkpointed`, `versions_collected` and `duration_ms` next to `compacted`.
- **Migration is tested on a real 0.5.44 data directory**: `tests/fixtures/server-0.5.44`, written by engine 0.5.44, holds a clean database, one with `options.json`, one whose last commits are only in its WAL, the legacy `grafeo.db` layout and a 0.5 backup.

### Changed

Requests that ran on 0.5.44 and now fail or answer differently.

- **Breaking: some query results change with the engine**: a GQL or SQL/PGQ number with a point is an exact decimal, sent over HTTP as `{"$decimal": "1.50"}`, over GWP as the protocol's decimal and over Bolt, which has no decimal type, as its text (`"1.50"`). GQL sorts nulls last in both directions, integer and decimal overflow and division by zero fail the statement (`22003`, `22012`) where they gave null, a GQL statement of one `INSERT` returns no rows, and an unknown function is an error instead of null.
- **SPARQL results keep their RDF terms where the format has them** ([grafeo#464](https://github.com/GrafeoDB/grafeo/issues/464)): SPARQL Results JSON (`/db/{name}/sparql` with `Accept: application/sparql-results+json`) and the graph store's N-Triples give the exact term (`uri`, `bnode`, a literal's `xml:lang` or `datatype`), where they guessed IRIs and blank nodes from the text. Rows from `/sparql`, `/query`, GWP and Bolt keep the plain values of 0.5: a literal of a known XSD type as that value (`30`, `true`), any other term as its text.
- **Breaking: an unknown query language is a 400**: `language` matches without regard to case and accepts `gql`, `cypher`, `graphql`, `gremlin`, `sparql`, `sql-pgq` and `sql`; anything else is a 400 `bad_request` naming it and the supported languages, on `/query`, `/batch` (before anything runs) and the WebSocket, and Bolt and GWP refuse it with their client error. It used to run as GQL, as did `"Cypher"` and `"SPARQL"`.
- **Breaking: a write conflict is a retryable 409**: a conflict with a concurrent transaction (also a serialization failure or deadlock) is a 409 `conflict` with the reason on a statement, `/tx/commit` and `/batch`, where it was a 400 on a statement and a 500 without detail on a commit. Over Bolt it is `Neo.TransientError.Transaction.Outdated` and over GWP GQLSTATUS `40001`, so drivers retry managed transactions.
- **A database that takes no writes for now is a 503 `unavailable`**: one closed by a restore or shutdown, or with an incomplete commit or a failed WAL; over Bolt it is `Neo.TransientError.General.DatabaseUnavailable`. An engine query timeout is a 408, and other query errors stay 400 with their message.
- **A failed commit ends the transaction**: the session leaves the registry, so a later call with it gets 404 `session_not_found` instead of reaching a transaction the engine already ended. A failed rollback ends it too.
- **Breaking (GWP): the catalog is the GQL catalog of the session's database** (gwp 0.3.2): the catalog service lists, creates and drops the engine schemas and graphs of the calling session's database (its `_database`), where its graphs used to be databases. A catalog call names its session (`session.catalog()` in the Rust client); one without a session works in `default`, and is refused when the server authenticates sessions.
- **Breaking (GWP): databases are created and dropped over HTTP only**: `POST /db` and `DELETE /db/{name}`; a `CreateGraph` with database settings (storage mode, memory limit, backward edges, threads, WAL) is refused with `INVALID_ARGUMENT`.
- **Breaking (GWP): sessions follow ISO/IEC 39075**: a session works in one database, picked with the new `_database` session parameter (default `default`), and `Configure(graph)` selects a named graph of that database (`SESSION SET GRAPH`; an unknown one is GQLSTATUS `42002`), where it used to switch databases. Clients that switched databases with `set_graph` set `_database` instead.
- **GWP session commands keep the open transaction**: setting the graph or schema and resetting the session keep it, where the server swapped the engine session and lost it, and a reset keeps the database. Switching `_database` with an open transaction is refused with `25G01`.
- **The GWP handshake reports the server**: as `GrafeoDB` and its version, instead of gwp's own name and version.
- **Compaction keeps the database as it is, in every build**: engine 0.6 `compact()` writes a checkpoint and drops old versions instead of building a separate read-only columnar store. The database keeps its storage mode and takes writes, and `POST /admin/{db}/compact` no longer returns 400 on builds without `compact-store`.
- **`options.json` stays next to the settings the engine now stores**: engine 0.6 records a database's memory limit, WAL settings, backward edges, schema checks, spill path and tier overrides in the file, but not the thread count nor the server's database type (`owl-schema`, `rdfs-schema`, `json-schema`), so the server still writes `options.json` and applies it on every reopen. A database whose `options.json` is missing or unreadable keeps the settings its file stores instead of falling back to engine defaults.
- **Index, graph and projection calls report engine errors**: creating or dropping an index, a graph or a projection on a database that is closing fails with 503 instead of doing nothing.
- **Database info, stats, schema and validation report a failed read** ([grafeo#416](https://github.com/GrafeoDB/grafeo/issues/416)): `GET /db/{name}`, `/db/{name}/stats`, `/db/{name}/schema`, `/admin/{db}/stats`, `/admin/{db}/validate`, the GWP graph info and the sync schema check fail with the engine's error (503 for a database that is closing) instead of reporting what an incomplete read saw. `GET /db` still lists every database: one whose counts can't be read shows 0 and logs a warning.
- **Studio follows the React Compiler rules**: graph nodes start on a fixed spiral instead of random positions before the force layout, and a query tab's language falls back to the database's default (SPARQL for RDF, GQL otherwise) without changing the tab. The create-database form resets when it opens and turns the WAL on when persistent storage is picked, and the graph view uses sigma 4's styles (same labels, arrows and pixel sizes).

### Deprecated

- **The `compact-store` feature enables nothing**: it's left out of `full`. Removed in 0.7.0.

### Removed

- **Breaking (metrics): `/metrics` has no `grafeo_block_stm_*` counters**: the engine removed them; they always read 0.

### Fixed

- **Query writes after a compaction are in the WAL** ([grafeo#558](https://github.com/GrafeoDB/grafeo/issues/558)): on a persistent database, a crash after `POST /admin/{db}/compact` and before the next checkpoint lost every HTTP, GWP and Bolt write since the compaction. Engine 0.6 logs them.
- **The change feed no longer misses RDF changes in an epoch it reported complete** ([grafeo#414](https://github.com/GrafeoDB/grafeo/issues/414)): engine 0.6 records a SPARQL or GraphQL update's triple changes at the epoch of its own commit, and only for updates that commit.
- **Restoring from a backup file leaves the file as it was**: it was opened read-write, which on engine 0.6 migrates a 0.5.x backup in place (with `.pre-0.6` copies in the backup directory) and leaves a WAL next to it. Restores open it read-only, and recovery from the safety backup removes a leftover WAL before writing the database back.
- **Creating a database no longer adopts the 0.5.x copy a migration keeps**: a directory with `data.grafeo.pre-0.6` (or its WAL) and no `data.grafeo` is refused with a 409, as other leftover database files are.
- **The GWP catalog honours `IF NOT EXISTS`, `OR REPLACE`, `IF EXISTS` and `AS COPY OF`** (#80): `if_not_exists` on an existing graph failed with `ALREADY_EXISTS`, `or_replace` did not replace, `copy_of` made an empty graph, and `if_exists` on a missing graph failed with `NOT_FOUND` while a drop always reported that the graph existed. `OR REPLACE` runs as a drop and a create (engine 0.6 does not parse `CREATE OR REPLACE GRAPH` yet), and a request with both `OR REPLACE` and `IF NOT EXISTS` is refused.
- **Studio's graph view draws edges for engine 0.6 results**: a relationship comes back as an object (`{_id, _type, _source, _target}`) where Studio expected a bare integer id, so `MATCH (a)-[r]->(b) RETURN a, r, b` showed the nodes only. Edges are drawn between their endpoints, labelled with their type, and integer ids from older engines still work.

### Security

- **Bolt runs nothing before a successful LOGON**: with boltr 0.2.0 a client could send HELLO, a LOGON with wrong credentials, then RESET, and RUN statements with full rights, because the server built an unrestricted database session before LOGON. A Bolt session now gets its database session only once LOGON succeeds, and an unknown principal is refused; every earlier release with the `bolt` feature and auth on was affected (the `-bolt` and `-full` images).
- **boltr 0.3.0** (from 0.2.0): the connection closes after a failed LOGON, a connection that doesn't log on times out (`--bolt-handshake-timeout`), and messages before LOGON are capped at 64 KiB (`--bolt-max-unauthenticated-message-size`).
- **zip 9.1.0 at build time** (from 3.0.0, through utoipa-swagger-ui 10): `cargo audit` and `cargo deny` flagged zip 3 for extraction flaws ([RUSTSEC-2026-0367](https://rustsec.org/advisories/RUSTSEC-2026-0367), [RUSTSEC-2026-0368](https://rustsec.org/advisories/RUSTSEC-2026-0368), [RUSTSEC-2026-0369](https://rustsec.org/advisories/RUSTSEC-2026-0369)). It only unpacked the bundled Swagger UI archive while compiling; the server binary never used it.
- **tokio 1.54.1** (from the yanked 1.54.0): fixes a race between `tokio::time::Interval` and the runtime's time driver that could use memory after it was freed ([RUSTSEC-2026-0384](https://rustsec.org/advisories/RUSTSEC-2026-0384)). Released builds weren't affected: 0.5.44 shipped before tokio 1.54.0.

### Dependencies

- **grafeo-engine 0.6.0** (pinned `=0.6.0`, from 0.5.44): the single-file format with migration on open, a WAL in `<file>.wal/` while a database is open, writes after `close()` that fail instead of being lost, recovery that stops at damage in the WAL, creation settings kept in the file ([grafeo#551](https://github.com/GrafeoDB/grafeo/issues/551)) and many query fixes, all in the [grafeo 0.6.0 changelog](https://github.com/GrafeoDB/grafeo/blob/main/CHANGELOG.md). `grafeo-engine` and `grafeo-common` are pinned exactly because they're implementation crates whose APIs may change in any release, and the `grafeo` facade doesn't yet re-export everything the server uses.
- **Breaking: Rust 1.99.0** (minimum, was 1.91.1): grafeo 0.6 requires it; the Docker builder image is `rust:1.99-slim` and the CI MSRV job checks it.
- **gwp 0.3.2** (from 0.2.1): a failed GWP commit ends the transaction, where every later begin on the session failed with `25G01`, a second begin on a session with a transaction gets `25G01`, and a commit, rollback and statement on one transaction no longer race. The idle session reaper rolls back the open transaction before closing the session, `--session-ttl 0` no longer panics it, and a GQLSTATUS error carries a gRPC code from its class (`42` is `INVALID_ARGUMENT`, `40` `ABORTED`) and a `gql-status` metadata entry, where it was always `INTERNAL`.
- **utoipa 6 and utoipa-swagger-ui 10** (from 5 and 9): `/api/openapi.json` stays OpenAPI 3.1.0 with the same paths and schemas; a nullable reference (`QueryResponse.counters`, the `/tx/begin` body) lists its schema before `null` in `oneOf`.
- **tower-http 0.7** (from 0.6): a request whose `Accept-Encoding` rejects every encoding, identity included (such as `*;q=0`), gets 406 Not Acceptable per RFC 9110 instead of an uncompressed body.
- **parking_lot 0.13, rand 0.10, sha2 0.11, sysinfo 0.39, sophia 0.10 and tokio-tungstenite 0.30**: API tokens are still 32 bytes from the thread-local CSPRNG, hashed with SHA-256; `sophia` loads OWL and RDFS schemas, `tokio-tungstenite` runs the WebSocket tests. The minimums are `tokio` 1.54.1 and `uuid` 1.29.
- **Studio on vite 8 and TypeScript 7**: with `@vitejs/plugin-react` 6, `eslint` 10, `eslint-plugin-react-hooks` 7 (with the React Compiler rules), `sigma` 4 and `graphology` 0.26. TypeScript 7 (`tsc`, installed as `@typescript/native`) sits next to TypeScript 6 under `typescript` for `typescript-eslint`, which doesn't support 7 yet.
- **Unused dependencies are removed**: `jsonschema` and `sophia_inmem` (the `json-schema` and `owl-schema` features never called them), `thiserror` from grafeo-http, `serde` from grafeo-maelstrom, `serde_json` and `tracing` from grafeo-sync, and Studio's `codemirror` and `@codemirror/lang-sql`. `@codemirror/commands`, which the editor imports, is a direct dependency.
- **Routine updates**: `cargo update` within the current requirements, Studio npm dependencies within their ranges, and GitHub Actions on their current major versions.

## [0.5.44] - 2026-10-04

Replication and data-safety release on engine 0.5.44: creation options survive a restart, write counters on every transport, upserts by key, graph-aware sync and replication and storage tiers in Studio; replicas no longer lose events, the sync endpoints check authorization, and creating a database never touches an existing one. It also ships the unreleased 0.5.42 changes below. The next engine release, grafeo 0.6.0, changes the on-disk format: once grafeo-server 0.6.0 has opened a database, 0.5.44 and older can't open it, so keep a backup to go back.

### Added

- **Write counters**: `/query` and the other HTTP query endpoints return `counters` (`nodes_created`, `nodes_deleted`, `edges_created`, `edges_deleted`, `properties_set`, `labels_added`, `labels_removed`) for statements that write, also when streaming; GWP puts them in `ResultSummary.counters`; Bolt returns Neo4j's `stats`, which drivers expose as `summary.counters`. Values above `i64::MAX` are sent as `i64::MAX` on GWP and Bolt.
- **`POST /db/{name}/upsert/nodes` and `/upsert/edges`**: create or update many nodes or edges by a key property in one all-or-nothing statement, optionally in a named graph. Rows are plain JSON objects. Returns `created`, `updated`, `skipped` and `skipped_rows`. A request the engine rejects (bad rows, a constraint or schema violation) is a 400, a missing graph a 404, a write conflict with a concurrent transaction a 409 (retry it), and an internal engine failure a 500.
- **Change events name their graph and previous labels**: `ChangeEventDto` has `graph` (absent for the default graph) and `before_labels` (on label changes), on the pull feed, SSE and WebSocket.
- **Graph-aware sync and replication**: `SyncChangeRequest` takes `graph`; replicas replay each write into the graph it came from and create a missing graph (outside schemas) on its first create. Label changes replicate.
- **Studio: storage tiers** ([#70](https://github.com/GrafeoDB/grafeo-server/issues/70)): persistent databases show each section's tier with a "Reload spilled sections" action, and the create dialog takes per-section tier overrides.

### Changed

- **Some queries that ran now fail**, as in openCypher: trailing input or `stmt; stmt` in one query string, an unnamed expression in `WITH`, `UNION` mixed with `UNION ALL`, and others listed in the engine's 0.5.44 changelog. Unaliased columns are named after their expression (`count(n)` instead of `count(...)`).
- **Breaking (sync clients): the change feed cursor**: `GET /db/{name}/changes` never splits an epoch across responses. When a response is cut at `limit`, `server_epoch` is the epoch of its last event; otherwise it is the newest epoch whose events are all recorded, which can be one below the current epoch while a write is in flight, and it never goes below `since - 1`. Resume with `since = server_epoch + 1` and keep the larger cursor. A client that passed `server_epoch` back as an inclusive `since` now sees repeats, and can loop on an epoch larger than `limit`. `grafeo-sync` and the built-in replica follow the new contract. Engine 0.5.44 records RDF triple changes without starting a new epoch, so a reader can still miss one that lands in an epoch it was just told is complete ([grafeo#414](https://github.com/GrafeoDB/grafeo/issues/414), fixed in 0.6.0).
- **Sync**: a pushed change the engine rejects (missing entity or endpoint, a node that still has edges, a schema violation) is reported in `conflicts` with a `write_failed:` reason instead of counting as applied; `labels` on a node `update` replaces the node's labels; and `POST /db/{name}/sync` on a read-only server returns 403.
- **Change streams end with a terminal event when they cannot keep up**: an SSE subscriber that falls behind gets `event: lagged` with `{"skipped": n, "since": e}` and a WebSocket subscription a `lagged` error with the same `detail` (the socket stays open): resume with `since=e`, the first epoch not delivered in full. A failed history read sends `event: error` (an internal failure reads "internal error", with the detail in the server log). A failed WebSocket query reads "internal error" in `detail` for an internal failure, with the real error in the server log. A browser `EventSource` reconnects with its original `?since=` unless the client closes it and resumes from the cursor it got. WebSocket subscriptions deliver the history from `since` first, then live changes, with no gap or repeat between them, like the SSE stream; before, they got history only when they started the database's feed. A WebSocket subscribe to a missing database, or one without CDC, is answered with an error.
- **Replicas reject writes over HTTP**: POST routes that write (create database, graphs, schemas, import, upserts, compact, index changes, restore) and client `POST /db/{name}/sync` return 503 `replica_mode` on a replica, as PUT, PATCH and DELETE already did; the replica applies the primary's changes internally. Queries, search, the change feed, backups, WAL checkpoints and token management (on builds with `auth`) stay available.
- **Tier overrides**: `force_disk` is rejected (400) for `Catalog`, `LpgStore` and `RdfStore`, which engine 0.5.44 cannot spill; Studio offers only Auto and Keep in RAM for them.
- **Upserts reject integers above `i64::MAX`** (400, naming the row and property) instead of rounding them to floats, so large keys no longer collide. serde_json still reads integers beyond `u64::MAX` or below `i64::MIN` as floats.
- **Epoch restore replays into a staging file**: the database is in Restoring (503) while the backup chain replays into `data.grafeo.restoring`, which is swapped in when ready; a chain that fails leaves the database untouched. An epoch the chain does not cover returns 400 with its own message instead of 500.
- **OpenAPI**: the upsert endpoints document `rows` as an array of objects and the 409 of a write conflict, and say that one call is one statement and that the body is limited by `GRAFEO_MAX_BODY_SIZE` (2 MiB by default, 413 above it).
- **`POST /admin/{db}/reload-eligible` takes an optional body** (the target fraction defaults to 0.7); an empty body with `Content-Type: application/json` counts as no body.
- **Build**: Rust toolchain pinned to 1.99.0 for local builds and CI; the MSRV stays 1.91.1 and CI checks it, with all features too. CI runs each crate's unit tests with all features (now including `grafeo-boltr` and `grafeo-sync`), the replication tests, the replica guard on a build without `auth`, the service tests on a build without the triple store, and clippy with all features.

### Fixed

- **Creation options were lost after a restart** ([#67](https://github.com/GrafeoDB/grafeo-server/issues/67)): `memory_limit_bytes`, `threads`, `backward_edges`, WAL settings, `spill_path` and `section_tiers` are stored in `options.json` next to the database and applied on every reopen, including after a restore. Databases created before 0.5.44 open as before. This is a server-side workaround; the engine stores these settings itself from grafeo 0.6.0 ([grafeo#551](https://github.com/GrafeoDB/grafeo/issues/551)), the release that also starts enforcing the memory limit ([grafeo#398](https://github.com/GrafeoDB/grafeo/issues/398)).
- **Stored options the engine rejects kept a database closed**: an `options.json` with a value the engine refuses (for example `threads: 0`) now opens the database with engine defaults and logs a warning. Value errors, unknown names and mistyped values (`"threads": "8"`) fall back, and the fallback keeps the stored database type (its graph model, and the schema checks of a JSON Schema database). A file that cannot be read as JSON, or one from before 0.5.44 (which has none), opens with the engine defaults as before. A graph model the build lacks keeps the database closed with its files untouched, and the error names the missing feature: this is an RDF database on a server built without the triple store (for example the GWP-only and Bolt-only images), because opening it as a property graph would rewrite the file without its RDF data.
- **Replicas and change streams lost events past the batch limit**: a burst of more than 500 events (one upsert or import of 1,000 rows is enough) was cut and the rest skipped.
- **A replica could skip a write recorded just after its poll**: the engine publishes an epoch before it records that write's change events, and the feed handed out that epoch as complete.
- **Replicas with `--data-dir` hung on their first epoch update** (a lock held while saving the replication epoch).
- **Change events of one transaction came back in arbitrary order**, so a replica could replay an edge before its endpoints.
- **The sync endpoints skipped authorization**: with `auth` on, any token could read every database's change feed and write through `POST /db/{name}/sync`. They now check the token's database scope, and `/sync` needs write access.
- **Replica apply conflicts were discarded**: they are logged and shown in `/admin/replication` until a restart.
- **One subscriber could stall or skip the live change feed for the others**: a `since` far ahead held the shared feed back until a restart, and a new subscriber could make it skip events earlier ones still waited for. Later subscribers no longer move the shared feed, and the first one starts it no later than the first epoch that can still gain events.
- **Live subscriptions hung when their database went away**: when a database is dropped, restored, compacted or created again under the same name, or its CDC is turned off, an SSE stream now ends with an `error` event and a WebSocket subscription with a `closed` error; the socket stays open. This holds also when a restore, or a drop and create, falls between two polls of the feed, or while a stream is still sending history: it ends instead of joining two histories.
- **Reusing a WebSocket `sub_id` left the old subscription running**, so changes arrived twice; subscribing again now replaces it, also when the new subscribe fails.
- **`DELETE /db/sync` on a replica deleted the database named `sync`**: the guard let through any path ending in `/sync` or `/changes`.
- **A malformed sync change could create a named graph** before it was rejected, and an `update` or `delete` aimed at a missing graph created it empty; only creates create graphs now.
- **Creating a database could adopt or delete an existing one on disk**: a database skipped at startup, one left with only its WAL (also a legacy `grafeo.db.wal`) or a dangling `data.grafeo` link was taken over by a new create, and a create that failed deleted its directory. Two creates of one name could also remove each other's files. `create` now refuses (409) and rolls back only what it made.
- **`POST /admin/{db}/restore/epoch` failed on engine 0.5.43+**, which refuses to restore over an existing database.
- **An interrupted epoch restore could leave a database without its file**: startup moves an orphaned `data.grafeo.pre-restore` back before opening and before creating an empty `default`. When a `data.grafeo` or a WAL is at the database path too, nothing moves and the log names both paths. When the copy cannot be moved back, startup stops with the path in the error for `default`, instead of creating an empty one next to the orphaned copy, and other databases stay closed. When a `data.grafeo` is present the database opens normally, `default` included. `POST /db` refuses a directory that holds an orphaned copy.
- **A dropped compaction request could remove the database until a restart (an in-memory one for good)**, and a dropped restore request could leave it in Restoring (503) until a restart: the database was put back only if the request waited. Compaction and both restores now run in a task of their own, which finishes and puts the database back whatever the request does.
- **CDC stopped after a restore on a primary** until a restart.
- **A full restore went on after the old database failed to close**; it now stops and keeps the database online.
- **Bolt: a map with a `_labels` key was sent as a node**, and an edge carrying a `_labels` property as a node; only engine node and edge shapes (with `_id`) become Bolt structures.
- **Studio**: storage tiers can be retried after a failed load; the backups section says when the server has no backup directory, shows load errors instead of an empty list, and no longer shows another database's backups when a slow answer arrives after switching databases.

### Security

- h2 0.4.19 (RUSTSEC-2026-0258), rustls 0.23.45 (RUSTSEC-2026-0285), crossbeam-epoch 0.9.21 (RUSTSEC-2026-0204), quinn-proto 0.11.19 (RUSTSEC-2026-0185), anyhow 1.0.104 (RUSTSEC-2026-0190), memmap2 0.9.11 (RUSTSEC-2026-0186), and the yanked chacha20 0.10.0 replaced by 0.10.2.

### Dependencies

- **grafeo-engine 0.5.44** (from 0.5.42, including 0.5.43): crash-safe checkpoints and WAL recovery (edges no longer doubled after a checkpoint and a restart, [grafeo#417](https://github.com/GrafeoDB/grafeo/issues/417)), indexes and constraints that survive a reopen, schema checks on every write path, commit and rollback in O(changes), and fixes to `ORDER BY`, `UNION`, aggregates, subqueries, `OPTIONAL MATCH`, `MERGE`, shortest paths and variable-length edges. See the engine changelog.

## [0.5.42] - Unreleased (ships in 0.5.44)

Storage tiers release on engine 0.5.42: storage tier introspection and control, and end-to-end search procedure coverage. Never released on its own: it ships in 0.5.44 (0.5.41 was not released as a server version either).

### Added

- **`GET /admin/{db}/storage-tiers`**: returns the current storage tier (`in_memory` / `on_disk` / `uninitialized`) of every section consumer in a database. Surfaces engine 0.5.42's `db.storage_tiers()` API.
- **`POST /admin/{db}/reload-eligible`**: brings spilled sections back into RAM in priority order, stopping when projected memory usage exceeds `target_fraction * memory_limit`. Body: `{ "target_fraction": 0.7 }`. Returns `{ "reloaded": <count> }`. Surfaces `db.reload_eligible()`.
- **`section_tiers` field on `DatabaseOptions`**: per-section tier override applied at db creation. Maps section names (`LpgStore`, `RdfStore`, `CompactStore`, `VectorStore`, `TextIndex`, `RdfRing`, `PropertyIndex`, `Catalog`) to tier strings (`auto` / `force_ram` / `force_disk`). Calls engine `Config::with_section_tier`.
- **Search procedure smoke coverage**: HTTP, GWP, and Bolt integration tests now exercise `CALL grafeo.search.text` end-to-end; HTTP also covers `CALL grafeo.search.vector`.

### Fixed

- **Bolt clients received nodes and relationships as plain dicts** ([grafeo#341](https://github.com/GrafeoDB/grafeo/issues/341)): node- and edge-shaped engine values now encode as Bolt `Node` and `Relationship` structures.

### Dependencies

- **grafeo-engine 0.5.42**: tiered storage (mmap spill, paged HNSW, packed RDF Ring), per-block columnar zone maps for selective range scans, WAL overlay for mutable mmap'd LPG, streaming top-K operator (planner fuses `ORDER BY ... LIMIT k`), `var.prop IN [literals]` property-index fast path, filter pushdown through `LeftJoin`/`Apply`/`Union`/`Unwind`. Also picks up engine 0.5.41's `CALL grafeo.search.*` procedures, `RawI64` columnar codec, disk-backed compact base, RDF/CDC memory breakdown blocks, and the WAL/CDC search-wrapper fix that previously made text/vector search silently no-op on file-backed DBs.

## [0.5.40] - 2026-04-20

Catalog release on engine 0.5.40: catalog name validation and simpler stats.

### Added

- **Catalog name validation**: `POST /db/{name}/graphs` and `POST /db/{name}/schemas` now return 400 `bad_request` when the supplied name contains `/`, matching engine 0.5.40's compound `schema/graph` storage-key rule. Previously surfaced as a scrubbed 500.

### Changed

- **`DatabaseStats.memory_bytes` override removed**: engine 0.5.40 now sets `memory_bytes` to the full heap breakdown itself, so `AdminService::database_stats` no longer recomputes it via `memory_usage().total_bytes`. `disk_bytes` override stays until the engine grows a proper accessor.

### Dependencies

- **grafeo-engine 0.5.40**: unified hybrid queries (`text_score()` / `text_match()` filter pushdown, BM25 top-K operator), native Float64 / Float32Vector codecs in CompactStore, `Session::execute_streaming` (experimental, not yet exposed by server), commit-failure auto-rollback, multi-schema transaction atomicity fix, MERGE index lookup, LayeredStore new-node visibility and post-`compact()` index fixes.

## [0.5.38] - 2026-04-13

Security hardening release on engine 0.5.38: operational maturity, auth improvements and Bolt protocol compliance. Breaking: with auth on, the API docs (`/api/docs`, `/api/openapi.json`) need credentials; behind a reverse proxy, rate limiting needs `--trusted-proxies` with the proxy CIDR or it keys on the proxy's address; a read-only server answers 503 instead of 403, so replica detection that matched on 403 must match 503. Internal errors no longer carry implementation details in `detail`; the server log has them.

### Added

- **Readiness endpoint**: `GET /ready` returns 200 when the server can serve queries, 503 otherwise (e.g. during restore). `/health` remains as liveness probe. Use `/ready` for Kubernetes readiness probes.
- **Token expiry**: `POST /admin/tokens` accepts optional `expires_in` (seconds) parameter. Expired tokens are automatically rejected. `expires_at` (Unix timestamp) returned in token responses.
- **Pluggable auth**: `AuthProviderTrait` trait enables custom authentication backends (JWT, LDAP, etc.). Built-in `StaticAuthProvider` implements bearer token, basic auth, and token store. `ServiceState::with_auth_provider()` accepts any `Arc<dyn AuthProviderTrait>`.
- **Security response headers**: all HTTP responses include `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Cache-Control: no-store`.
- **Graceful shutdown drain**: on SIGTERM, active sessions are drained for up to `--shutdown-timeout` seconds (default: 30) before force-rollback. Prevents data loss during rolling deployments.
- **Bolt bookmark propagation**: `COMMIT` now returns a monotonic `"bookmark": "grafeo:tx:{N}"` in response metadata, enabling causal consistency in Neo4j drivers.
- **Bolt mutation detection**: `RUN` response metadata `"type"` field correctly reports `"w"` for write queries and `"r"` for reads, enabling proper driver routing decisions.
- **Bolt native Path encoding**: `Value::Path` now encodes as `BoltValue::Path` with proper `BoltNode` and `BoltUnboundRelationship` structures instead of a generic dictionary.
- **CLI flags**: `--trusted-proxies` (CIDR list for X-Forwarded-For), `--max-body-size` (request body limit, default 2 MB), `--max-batch-size` (max queries per batch, default 1000), `--shutdown-timeout` (graceful drain period, default 30s).
- **Studio: admin UI redesign**: top nav renames "Admin" to "Databases". New routes: `/databases` (list page with server stats strip and overview cards), `/databases/:name` (flat details page with stats, backups, danger zone), `/tokens` (standalone, visible when `auth` feature is compiled). Legacy `/admin/*` URLs redirect.
- **Backup labels**: optional user-supplied label on full backups, stored in a `labels.json` sidecar per database backup directory. Validated as `[A-Za-z0-9_-]{1,32}`. Corrupt sidecars are logged and ignored so listings still work.
- **Studio: restore to epoch**: UI dialog with epoch number input and clickable backup pills that pre-fill the field. Row-level Restore button disabled on non-full backups with tooltip.
- **Cross-database restore**: `RestoreRequest` accepts optional `source_db` field to restore from another database's backup directory. Enables prod-to-staging restore flows.
- **Studio auth gating**: `/studio` routes gated behind HTTP Basic auth when `--auth-user`/`--auth-password` are set. Browsers show a native credential prompt via `WWW-Authenticate: Basic` on 401.
- **Studio: database sidebar**: sidebar database picker replaced with `<select>` dropdown with inline node/edge counts and "Manage" link to details page.

### Changed

- **Middleware ordering**: rate limiting now runs before authentication, throttling brute-force attempts before paying auth verification cost.
- **Swagger/OpenAPI behind auth**: `/api/docs` and `/api/openapi.json` are now inside the auth middleware scope. When auth is enabled, API docs require valid credentials.
- **Read-only returns 503**: `ServiceError::ReadOnly` now maps to HTTP 503 (Service Unavailable) instead of 403, clearer for replicas and orchestrators.
- **Internal errors scrubbed**: `ServiceError::Internal` no longer exposes implementation details in HTTP responses. Full error logged server-side at `error!` level, clients receive generic "internal server error".
- **Token store permissions**: `tokens.json` is written with 0600 permissions on Unix (owner read/write only).

### Fixed

- **Studio: graph view fix**: node detection now recognizes Grafeo's `_id`/`_labels` format. Edge inference classifies columns as node/integer/other and treats K node columns with (K-1) integer columns as a path. Display labels use `name`/`title`/`id` properties.
- **Restore-to-epoch file lock**: the old database handle was not closed before the engine replaced the file on disk, causing every `restore_to_epoch` call to fail with a file lock error. Fix: close and drop the handle before the engine call, with recovery logic that reopens the on-disk file if the engine fails mid-write.
- **Database stats showing 0 B**: `detailed_stats()` reported near-zero `memory_bytes` (buffer_manager.allocated() only) and `None` for `disk_bytes` (wrong path type). Service layer now overrides with `memory_usage().total_bytes` and recursive directory walk of the per-db data directory.
- Incremental backup always failed after full backup: WAL rotation after backup ensures new writes are visible to subsequent incrementals (#267) (engine 0.5.38).
- Edge variables in multi-hop queries returned as raw IDs instead of full maps with properties (#268) (engine 0.5.38).
- Weighted hybrid search inverted vector ranking: closer vectors now correctly rank higher with `fusion="weighted"` (engine 0.5.38).

### Security

- **Fixed Cypher injection in JSON schema loading**: `type_name` from user-provided JSON schemas was interpolated directly into Cypher query strings with insufficient sanitization. Label names are now validated against `^[a-zA-Z_][a-zA-Z0-9_]*$`.
- **Fixed X-Forwarded-For spoofing**: rate limiting unconditionally trusted the `X-Forwarded-For` header from any client. XFF is now only parsed when the TCP peer matches `--trusted-proxies` (default: loopback only).
- **WebSocket origin validation**: `/ws` upgrade now validates the `Origin` header against configured `--cors-origins`, preventing cross-site WebSocket hijacking.
- **Batch query limit**: `POST /batch` now enforces `--max-batch-size` (default: 1000), preventing unbounded resource consumption.
- **Explicit body size limit**: HTTP request bodies are limited to `--max-body-size` (default: 2 MB) via explicit `DefaultBodyLimit`.

### Dependencies

- **grafeo-engine 0.5.38**: quantized vector indexes (`"scalar"`, `"binary"`, `"product"` quantization for 4x memory reduction), EXPLAIN/PROFILE for all 6 query languages, parser recursion depth limits (DoS prevention), Unicode identifiers, `!=` operator, parser language-prefixed errors.

## [0.5.37] - 2026-04-12

SPARQL compliance release on engine 0.5.37: SHACL validation, graph projections, incremental backup and Arrow export.

### Added

- **Graph projection endpoints**: `POST/GET /admin/{db}/projections`, `DELETE /admin/{db}/projections/{name}` for creating filtered virtual subgraphs (node labels + edge types).
- **SHACL validation** (`shacl` feature): `POST /admin/{db}/validate/shacl` validates default or named graph against SHACL shapes, returns conformance report with violations.
- **Incremental backup**: `POST /admin/{db}/backup/incremental` for WAL-based incremental snapshots, `POST /admin/{db}/restore/epoch` for point-in-time recovery.
- **Arrow IPC export** (`arrow-export` feature): `Accept: application/vnd.apache.arrow.stream` on any query endpoint returns Arrow IPC bytes (DuckDB, Polars, pandas compatible).
- **Turtle content negotiation**: `text/turtle` accepted in Graph Store Protocol with proper `@prefix`/`@base` extraction to SPARQL prologue.
- **Feature flags**: `shacl`, `ring-index`, `arrow-export` added to feature chain and `full` tier.

### Changed

- **Backup workarounds removed**: `backup_full()` now works on Windows and read-only databases (grafeo#258 fixed in engine). Removed platform and access-mode guards from `backup_database()` and `do_restore()`.

### Fixed

- **Turtle `@prefix`/`@base` in INSERT DATA**: Graph Store Protocol now extracts directives into SPARQL prologue instead of embedding them inside data blocks (per SPARQL 1.1 Update spec).
- **Graph Store error message**: unsupported content type error now lists both accepted types.
- Incremental backup could skip WAL records (grafeo#258).
- File manager leaked temp files on checkpoint failure (grafeo#258).

### Dependencies

- **grafeo-engine 0.5.37**: SPARQL compliance pass (18 spec gaps, 109 W3C tests), Ring Index planner, dictionary encoding, COUNT(*) fast paths, SHACL validation, Arrow bulk export, SPARQL EXPLAIN/PROFILE.

## [0.5.36] - 2026-04-12

Access control release on engine 0.5.36: role-based access control and per-database token scoping, on the engine's Identity, Role and session-level permission checks.

### Added

- **Per-database token scoping**: runtime token CRUD with role and database restrictions ([#52](https://github.com/GrafeoDB/grafeo-server/issues/52), implementation by [@Michaelzag](https://github.com/Michaelzag)).
  - `POST /admin/tokens`: create a scoped API token (plaintext returned once).
  - `GET /admin/tokens`: list all tokens (metadata only).
  - `GET /admin/tokens/{id}`: get a single token.
  - `DELETE /admin/tokens/{id}`: revoke a token (immediate effect).
- **Token roles**: `admin` (full access), `read-write` (data mutations), `read-only` (queries only). Mapped to engine `Role::Admin`, `Role::ReadWrite`, `Role::ReadOnly`.
- **Token database scoping**: tokens can be restricted to specific databases. Empty list = all databases. Enforced at the HTTP middleware layer (403 for scope violations).
- **`TokenStore`**: SHA-256 hashed token storage in `{data_dir}/tokens.json` with atomic writes via temp file + rename.
- **`AuthContext::identity()`**: builds engine `Identity` from token metadata, caps to `ReadOnly` when server is in read-only mode.
- **CLI flags**: `--auth-user` / `--auth-password` for HTTP Basic auth, `--token-store-path` for explicit token store location.
- **HTTP Basic auth**: `Authorization: Basic <base64>` with constant-time comparison (always admin scope).
- **GWP identity-scoped sessions**: GWP (gRPC) connections now pass authenticated identity through to session creation via `SessionConfig.auth_info`. Sessions are scoped to the token's role, with engine-level permission enforcement.
- **BoltR identity-scoped sessions**: Bolt v5.x connections now pass authenticated identity via `set_session_auth()` after LOGON. Sessions are recreated with the token's role, matching HTTP transport behavior.

### Changed

- **Identity-scoped sessions**: all HTTP route handlers (query, batch, transaction, SPARQL protocol, Graph Store protocol, WebSocket) now create sessions via `session_with_identity()` instead of `session()`. The engine enforces statement-level permissions after parsing, before execution.
- **`check_bearer` returns `Option<TokenInfo>`** instead of `bool`, carrying role and database scope through the middleware chain.
- **`TokenScope.role` uses engine `Role` enum** instead of string, with serde bridge for JSON wire format (`"admin"`, `"read-write"`, `"read-only"`).
- **`session_read_only()` replaced**: all GWP and BoltR backends use `session_with_role(Role::ReadOnly)` instead of the deprecated `session_read_only()`.
- **Permission denied errors**: engine `PermissionDenied` (via `QueryError::Semantic`) now maps to `ServiceError::Forbidden` (HTTP 403) instead of `BadRequest` (400).
- **`--auth-token` preserved**: legacy single token stays as root/bootstrap credential with implicit `Admin` role and no database restrictions.
- **Token store auto-activation**: only derives `{data_dir}/tokens.json` when at least one credential is configured, preventing spurious auth activation from `--data-dir` alone.
- **GWP/BoltR validators use PendingAuth mechanism** (DashMap) to pass full `TokenInfo` from validator to backend.
- **GWP/BoltR sessions preserve identity** across database switches and session resets.

### Dependencies

- **grafeo-engine 0.5.36**: role-based access control, `Identity`/`Role`/`StatementKind` types, `session_with_identity()`, `session_with_role()`, `PermissionDenied` error with context.
- **gwp dependency updated to 0.2.1**: `AuthValidator` returns `AuthInfo`, `SessionConfig` carries `auth_info`.
- **boltr dependency updated to 0.2.0**: `AuthValidator` returns `AuthInfo`, `BoltBackend.set_session_auth()`.

## [0.5.35] - 2026-04-11

Backup release on engine 0.5.35: backup and restore and CDC error handling, with the engine's non-exhaustive enums, private `QueryResult` rows and new feature flags.

### Added

- **Backup/restore endpoints**: hot snapshots via MVCC, no write downtime ([#53](https://github.com/GrafeoDB/grafeo-server/pull/53) by [@Michaelzag](https://github.com/Michaelzag)).
  - `POST /admin/{db}/backup`: create a `.grafeo` snapshot.
  - `GET /admin/{db}/backups`: list backups for a database.
  - `GET /backups`: list all backups across databases.
  - `POST /admin/{db}/restore`: restore from a backup file (automatic safety backup before restore).
  - `DELETE /backups/{filename}`: delete a backup file.
  - `GET /backups/download/{filename}`: download a backup file.
- **CLI flags**: `--backup-dir` (backup storage directory), `--backup-retention` (keep N most recent per database).
- **ArcSwap database handle**: `DatabaseEntry.db` changed from `Arc<GrafeoDB>` to `ArcSwap<GrafeoDB>` for lock-free hot-swapping during restore. Callers get 503 during restore instead of 404 ([#53](https://github.com/GrafeoDB/grafeo-server/pull/53) by [@Michaelzag](https://github.com/Michaelzag)).
- **Sync pull CDC validation**: `POST /sync/{db}/pull` now returns 400 with an explanatory message when CDC is not enabled on the database, instead of silently returning empty results ([#55](https://github.com/GrafeoDB/grafeo-server/pull/55) by [@Michaelzag](https://github.com/Michaelzag)).
- **`lpg` feature flag**: new explicit LPG data model feature, forwarded through `grafeo-service` to `grafeo-engine/lpg`. Included in `default` and `full` tiers.
- **`triple-store` feature flag**: replaces `rdf` as the canonical name for RDF/triple store support. `rdf` kept as deprecated alias.

### Changed

- **`QueryResult.rows` now private**: all access migrated to `.rows()`, `.into_rows()`, and `QueryResult::from_rows()` constructor.
- **`#[non_exhaustive]` on all engine enums**: all `match` on `Value`, `EntityId`, `ChangeKind`, `SchemaInfo` now include wildcard arms.
- **Feature rename**: `rdf` -> `triple-store` in `grafeo-service` and binary crate features. `sparql` feature now depends on `triple-store` directly.
- **`full` tier updated**: includes `lpg` and uses `triple-store` instead of deprecated `rdf` alias.

### Fixed

- WAL not replayed on reopen: data no longer lost across restarts without explicit checkpoint ([grafeo#252](https://github.com/GrafeoDB/grafeo/issues/252)) (engine 0.5.35).
- CDC event log unbounded memory: epoch-based and count-based retention with BufferManager eviction ([grafeo#250](https://github.com/GrafeoDB/grafeo/issues/250)) (engine 0.5.35).
- Graph/schema context validation: reject nonexistent targets, `drop_graph()` auto-clears active context ([grafeo#245](https://github.com/GrafeoDB/grafeo/issues/245)) (engine 0.5.35).

### Dependencies

- **grafeo-engine 0.5.35**: section-based container format, `grafeo-storage` crate extraction, incremental backup API (`backup_full()`/`backup_incremental()`/`restore_to_epoch()`), CDC retention and eviction, WAL replay fix, block-based LPG/RDF section formats, persona-based feature profiles.

## [0.5.34] - 2026-04-07

Schema release on engines 0.5.33 and 0.5.34: the schema hierarchy, a compact endpoint, bulk import and two engine releases of query fixes.

### Added

- **GQL schema namespace endpoints**: `GET /db/{name}/schemas`, `POST /db/{name}/schemas`, `DELETE /db/{name}/schemas/{schema}` for listing, creating, and dropping ISO/IEC 39075 schema namespaces with full data isolation.
- **Compact endpoint**: `POST /admin/{db}/compact` converts a live database to a memory-efficient columnar read-only store (`compact-store` feature). One-way operation, requires exclusive access.
- **Bulk TSV import**: `POST /db/{name}/import/tsv` for fast edge list ingestion bypassing per-edge transaction overhead (10-100x throughput).
- **`compact-store` feature flag**: forwarded through `grafeo-service` to `grafeo-engine`, included in `full` tier.
- **GWP session schema context**: `SessionProperty::Schema` now calls `session.set_schema()`, `ResetTarget::Schema` calls `session.reset_schema()`. GWP catalog operations (`list_schemas`, `create_schema`, `drop_schema`) now delegate to the engine instead of returning a hardcoded single schema.

### Changed

- **Non-exhaustive enum handling**: all `match` on engine enums (`SchemaInfo`, `ChangeKind`) now include wildcard arms for forward compatibility.

### Fixed

- WAL deadlock on property mutations: store mutation applied before WAL logging (engine 0.5.33 or 0.5.34).
- Multi-aggregate extraction: `sum(a) + count(b)` correctly extracts all aggregates (engine 0.5.33 or 0.5.34).
- Mixed `WITH ... WHERE`/HAVING: non-aggregate conjuncts stay as WHERE (engine 0.5.33 or 0.5.34).
- Null property pattern matching: `MATCH (n {key: null})` matches absent and explicitly null (engine 0.5.33 or 0.5.34).
- MERGE null key matching: `MERGE (n:T {a: null, b: 'x'})` correctly finds existing nodes (engine 0.5.33 or 0.5.34).
- `SET += {key: null}` removes property instead of keeping null (engine 0.5.33 or 0.5.34).
- Negative LIMIT clamped to 0 instead of syntax error (engine 0.5.33 or 0.5.34).
- `i64::MIN` literal parsing: `-9223372036854775808` folds at parse time (engine 0.5.33 or 0.5.34).
- NaN/Inf float literals recognized in GQL and Cypher (engine 0.5.33 or 0.5.34).
- `nodes(path)` returns property maps instead of raw IDs (engine 0.5.33 or 0.5.34).
- Cyclic VLP pattern matching: `MATCH p=(s)-[:R*]->(s)` filters via `id()` equality (engine 0.5.33 or 0.5.34).
- VLP default depth raised: unbounded `[*]` expands up to `min_hops + 100` (engine 0.5.33 or 0.5.34).
- WAL sync counter race: `fetch_sub` preserves concurrent increments (engine 0.5.33 or 0.5.34).
- `delete_node_edges` self-loop deduplication via HashSet (engine 0.5.33 or 0.5.34).
- CompactStore multi-table edge types across label pairs (engine 0.5.33 or 0.5.34).
- `round()`/`floor()`/`ceil()` return Float64 instead of truncating to Int64 (engine 0.5.33 or 0.5.34).
- `CALL ... YIELD` with aggregation now works over procedure results (engine 0.5.33 or 0.5.34).
- Cypher keyword-as-label: `Order`, `By`, `Skip`, `Limit` usable as node labels (engine 0.5.33 or 0.5.34).
- `CAST(bool AS INT)`: `true` casts to `1` (engine 0.5.33 or 0.5.34).
- List `+` concatenation: `[1, 2] + [3, 4]` returns `[1, 2, 3, 4]` (engine 0.5.33 or 0.5.34).
- Parameter substitution in multi-statement queries (engine 0.5.33 or 0.5.34).
- ORDER BY + LIMIT/SKIP: SKIP and LIMIT apply after ORDER BY (engine 0.5.33 or 0.5.34).
- SET self-reference: `SET n.value = n.value + 1` pre-computes before write (engine 0.5.33 or 0.5.34).
- `size(collect())` nested aggregate no longer panics (engine 0.5.33 or 0.5.34).
- `SUM()` on empty result set returns null per ISO GQL (engine 0.5.33 or 0.5.34).
- `cypher` feature now correctly depends on `gql` (engine 0.5.33 or 0.5.34).

### Dependencies

- **grafeo-engine 0.5.33**: GraphChallenge algorithms (k-truss, triangle counting, subgraph isomorphism, stochastic block partition), TSV/MMIO bulk import, `RdfGraphStoreAdapter` bridging RDF to LPG algorithms, Kahan compensated summation, WAL `sync_all()` outside lock.
- **grafeo-engine 0.5.34**: GQL schema hierarchy (`CREATE SCHEMA`/`DROP SCHEMA`, `SESSION SET SCHEMA`), streaming RDF triple sink (`TripleSink`, `BatchInsertSink`, `CountSink`), deterministic snapshot export, `#[non_exhaustive]` on 13 public enums, `LabelRegistry` combined lock.

## [0.5.32] - 2026-04-04

Replication correctness release on engine 0.5.32: atomic batch replay, read-only replica enforcement, HLC timestamps, and Maelstrom and Jepsen testing.

### Added

- **Replication integration tests**: end-to-end primary-to-replica data flow tests via `SyncService::pull()` + `apply()`, including session-driven mutations (INSERT/SET/DELETE via GQL), epoch persistence roundtrip.
- **`ReplicationMode::is_primary()` accessor**: complements `is_replica()` for symmetric replication mode checks.
- **Engine-level read-only on replicas**: `QueryService` creates read-only sessions on replicas via `session_read_only()`, preventing mutations through `POST /query` across all transports (HTTP, GWP, BoltR). Previously only PUT/PATCH/DELETE were blocked by middleware.
- **`ServiceState::is_query_read_only()`**: combines global read-only flag with replica detection for all transports.
- **Maelstrom consistency test node** (`crates/grafeo-maelstrom`): standalone Rust binary implementing Maelstrom's `lin-kv` protocol with primary-replica replication model, write/CAS forwarding, LWW conflict resolution, and HLC timestamps. Run with `maelstrom test -w lin-kv --consistency-models read-uncommitted`.
- **Jepsen test harness** (`jepsen/`): Clojure project for Docker-based chaos testing with network partition (docker pause) and crash (docker kill) nemeses, eventual consistency checker.

### Changed

- **Atomic sync apply**: `SyncService::apply()` now wraps all mutations in a session transaction for all-or-nothing visibility. Readers on replicas never see partial batch state. Uses new session CRUD methods (`set_node_property`, `delete_node`, etc.) for transactional property updates and deletions.
- **Persistent replica epoch**: `ReplicationState::with_persistence(data_dir)` saves per-database epoch to `{data_dir}/.replica-epochs` on each advance. Replicas resume from their last position after restart instead of re-fetching from epoch 0.
- **HLC timestamp comparison**: `server_is_newer()` now explicitly converts `u64` client timestamps to `HlcTimestamp` for type-safe comparison, compatible with grafeo-engine 0.5.32's HLC-based CDC timestamps.
- **CDC auto-activation**: server automatically enables CDC on all databases when running as a replication primary, ensuring all mutations (both direct API and session-driven) produce change events.

### Dependencies

- **grafeo-engine 0.5.32**: CDC opt-in per session (`set_cdc_enabled`, `session_with_cdc`), Hybrid Logical Clock for causal consistency, `GrafeoDB::compact()` columnar read-only store, session CRUD methods, Gremlin `valueMap()`/`elementMap()`, sibling CALL block scope fix, push-based aggregator hash collision fix, Cypher ORDER BY zero fix.

## [0.5.30] - 2026-03-30

### Added

- **W3C SPARQL 1.1 Protocol**: `GET/POST /db/{name}/sparql` with `application/sparql-query`, `application/sparql-update`, form-encoded, and JSON content types, plus Accept-based response negotiation (SPARQL Results JSON).
- **W3C Graph Store HTTP Protocol**: `GET/PUT/POST/DELETE/HEAD /db/{name}/graph-store` with `?default` and `?graph=<iri>` for RESTful named graph CRUD.
- **SPARQL Results JSON**: W3C-compliant response format with typed term bindings for SELECT and boolean for ASK.
- **Snapshot endpoint**: `POST /admin/{db}/snapshot` writes a point-in-time `.grafeo` snapshot (requires `async-storage` + `grafeo-file` features).
- **`async-storage` feature flag**: forwards engine's async WAL and storage operations, included in `full` tier.

### Changed

- **`DatabaseEntry.db` is now `Arc<GrafeoDB>`**: internal refactor enabling direct use of engine async methods; all existing access auto-derefs transparently.
- **WAL checkpoint uses native async**: `wal_checkpoint` service method calls `async_wal_checkpoint()` when `async-storage` is enabled, removing manual `spawn_blocking` wrapper.

### Fixed

- Single-file `.grafeo` storage broken in bindings: `grafeo-file` feature was missing from engine defaults (0.5.28).
- Integer arithmetic overflow panic: checked arithmetic now returns NULL on overflow (0.5.29).
- Label intersection across MATCH clauses: `MATCH (n:A) MATCH (n:B)` now filters to both labels (0.5.29).
- CASE WHEN with NULL aggregate returned NULL when WHEN branch was true (0.5.29).
- EXISTS with property filters silently dropped WHERE clause (0.5.29).
- Keywords as property names (`order`, etc.) rejected in property contexts (0.5.29).
- Gremlin `hasLabel` on edges, `coalesce()` semantics, `group().by()` two-pass, `optional()` per-row semantics, `values()` null filtering, `addE` with `as()` labels, `or()` three-valued logic (0.5.29).
- SPARQL functions in SELECT projections, IN/NOT IN operators, BOUND() with OPTIONAL (0.5.29).
- SQL/PGQ unbounded variable-length paths, COUNT(column) NULL skipping, CASE expressions, outer SELECT projection, ORDER BY on aggregate aliases (0.5.29).
- SPARQL dateTime extraction functions (YEAR, MONTH, DAY, etc.) with timezone offsets (0.5.30).
- SPARQL LANGMATCHES() RFC 4647 basic filtering with wildcard support (0.5.30).
- SPARQL LANG() companion columns tracked through triple scans (0.5.30).
- SQL/PGQ parameter references (`$name`, `$min_age`) in WHERE clauses (0.5.30).
- SQL/PGQ HAVING inline aggregates (`HAVING COUNT(*) > 0`) now extracted correctly (0.5.30).
- SQL/PGQ zero-length paths (`*0..N`) now emit source node as 0-hop match (0.5.30).
- Cypher `collect(DISTINCT ...)` through non-aggregate function calls (0.5.30).

### Dependencies

- **grafeo-engine 0.5.30**: async storage foundation (`async_wal_checkpoint()`, `async_write_snapshot()`), Turtle/N-Quads parser and serializer, declarative `.gtest` spec test framework (2500+ tests), EXISTS in RETURN, GQL aggregate detection in WITH, adjacency list memory optimization (SmallVec to Vec), Gremlin rewrites (`coalesce`, `optional`, `group().by()`, `addE`, `or()`), SQL/PGQ HAVING inline aggregates and zero-length paths, SPARQL dateTime/LANGMATCHES functions, 86 stale spec test skips removed.

## [0.5.27] - 2026-03-27

Versioning release on engine 0.5.27: from here grafeo-server uses **lockstep versioning** with the grafeo engine, so server and engine share one version number. This replaces the independent 0.4.x series.

### Fixed

- WAL directory-format data loss on close (#174) (engine 0.5.27).
- UNWIND variable silently dropped in SET clause (#172, present since 0.5.14) (engine 0.5.27).
- SET n:Label drops variable binding (#178, #182) (engine 0.5.27).
- EXISTS/COUNT subquery bugs (target-side correlation, end-node label verification) (engine 0.5.27).
- CREATE after MATCH creates phantom nodes (#181) (engine 0.5.27).
- `labels(n)`/`type(r)` in aggregation (#187) (engine 0.5.27).
- GROUP BY on list-valued keys, ORDER BY complex expressions leaked synthetic columns (engine 0.5.27).
- SPARQL GROUP BY/ORDER BY with expressions (engine 0.5.27).
- Single-file storage silent failure when WAL disabled (#185) (engine 0.5.27).
- Windows read-only file ops failure (engine 0.5.27).

### Dependencies

- **grafeo-engine 0.5.27**: GQL conformance (ISO/IEC 39075:2024, 234 queries cross-validated), SQL/PGQ GROUP BY/HAVING, post-edge quantifiers, path alternation, vector search filter optimization, adjacency inline capacity raised (SmallVec 4 to 8).

## [0.4.9] - 2026-03-25

### Added

- **Offline-first changefeed** (`sync` feature): `GET /db/{name}/changes?since={epoch}&limit={n}` returns a paginated JSON array of CDC events (creates, updates, deletes) for nodes, edges, and RDF triples. Store `server_epoch` from the response and pass it as `since` on the next poll to receive only new changes.
- **Offline-first sync apply** (`sync` feature): `POST /db/{name}/sync` accepts a `{ client_id, last_seen_epoch, changes: [...] }` body and applies the changeset with last-write-wins (LWW) conflict resolution. Returns `{ server_epoch, applied, skipped, conflicts, id_mappings }`. The `id_mappings` array maps each create request (by index) to the server-assigned entity ID. Idempotent: replaying the same request twice produces the same state.
- **RDF triple events in changefeed**: SPARQL INSERT DATA / DELETE DATA mutations now appear in the changefeed with `entity_type: "triple"` and N-Triples-encoded `triple_subject`, `triple_predicate`, `triple_object`, and `triple_graph` fields (requires `cdc` + `rdf` features in grafeo-engine).
- **SSE push changefeed** (`push-changefeed` feature): `GET /db/{name}/changes/stream` streams CDC events as Server-Sent Events in real time. A `ChangeHub` background task polls each database at 100ms intervals and broadcasts to all connected subscribers. Clients receive a JSON-encoded `ChangeEventDto` in each `data:` field. Compatible with browsers, Dart/Flutter, and any HTTP/1.1 SSE client.
- **WebSocket CRDT subscriptions** (`push-changefeed` feature): the existing `/ws` WebSocket endpoint now accepts `Subscribe` and `Unsubscribe` messages. Each subscription is identified by a client-supplied `sub_id` and receives `Change` events as they arrive; multiple databases can be subscribed simultaneously on a single connection.
- **Schema version awareness** (`sync` feature): `SyncRequest` now accepts an optional `schema_version` field (FNV-1a hex hash over sorted label names and property keys). When present and mismatched, `SyncResponse` sets `schema_mismatch: true` and always returns `server_schema_version` so clients can detect drift even without sending their own version.
- **CRDT counter properties** (`sync` feature): `SyncChangeRequest` accepts a `crdt_op` field (`GrowAdd` for G-Counter, `Increment` for PN-Counter) alongside `crdt_property`. When set, the server merges the counter value instead of applying last-write-wins. CRDT operations are commutative and idempotent across replicas.
- **`grafeo-sync` helper crate**: thin async HTTP client wrapping the sync wire protocol. `SyncClient::pull()`, `push()`, and `sync()` handle epoch tracking automatically. Suitable for use in Dart/Flutter, WASM, and Rust-native clients.
- **Offline-first guide**: `docs/guides/offline-first.md` covers the full poll-push-sync cycle, wire protocol reference, Dart/Flutter example (local `grafeo_dart` FFI + `SharedPreferences` epoch tracking), WASM/browser example (`localStorage` + Service Worker buffering), conflict handling, and ID mapping patterns.
- **Primary-replica replication** (`replication` feature): CDC-based streaming replication for read-scalability.
  - `ReplicationMode` enum: `Standalone` (default), `Primary` (read-write, advertises itself), `Replica` (read-only, polls primary).
  - Replica instances reject all write operations (POST/PUT/PATCH/DELETE) with `503 Service Unavailable` and `{"error": "replica_mode"}`.
  - Background poll task fetches `GET /db/{name}/changes?since={epoch}&limit=500` on the primary every 500ms and applies events via `SyncService::apply()`; per-database epoch progress tracked in `ReplicationState`.
  - `GET /admin/replication`: returns current mode, primary URL (replica mode), and per-database `{ last_applied_epoch, last_error }`.
  - Configured via `--replication-mode` (`standalone` | `primary` | `replica`) and `--primary-url` CLI args, or `GRAFEO_REPLICATION_MODE` / `GRAFEO_PRIMARY_URL` env vars.

### Changed

- `ChangeEventDto` extended with `triple_subject`, `triple_predicate`, `triple_object`, `triple_graph` fields; `entity_type` now also accepts `"triple"`; `#[derive(Clone)]` added for broadcast channel support.
- `full` tier now includes `sync`, `push-changefeed`, and `replication` features.
- 123 total integration tests (10 new sync/CRDT/SSE/schema tests); 57 grafeo-service unit tests (6 new replication tests); new tests cover edge creates with id_mappings remapping, updates/deletes applied count, LWW conflict detection, limit/pagination, validation error reasons, and replication mode/epoch tracking.

### Fixed

- **Bolt encoding for CRDT counters**: `grafeo-boltr` now encodes `Value::GCounter` and `Value::PnCounter` to `BoltValue::Integer` (resolved totals) so Bolt clients receive a usable scalar rather than a missing match arm compile error.

### Dependencies

- Bumped grafeo-engine and grafeo-common to **0.5.25** (RDF CDC bridge, CDC structural metadata on create events, `Value::GCounter` and `Value::PnCounter` variants).

## [0.4.8] - 2026-03-24

### Added

- **Engine Prometheus metrics integration**: `/metrics` endpoint now includes per-database engine metrics (when the `metrics` feature is enabled), appended to existing server-level Prometheus output.
- **Read-only mode**: `--read-only` / `GRAFEO_READ_ONLY` opens all databases in read-only mode; mutating operations return HTTP 403 with `"read_only"` error code; `ServiceError::ReadOnly` variant added to the service error enum.
- **`temporal` feature flag**: forwards the engine's append-only versioned properties feature through the feature chain.
- **`jsonl-import` and `parquet-import` feature flags**: forward engine LOAD DATA format support for JSONL and Parquet imports.
- **`metrics` feature flag**: forwards engine-level Prometheus metrics collection.
- **`import` composite feature**: enables both `jsonl-import` and `parquet-import` in one flag.

### Changed

- `full` tier now includes `temporal`, `import`, and `metrics` features.
- `detect_features()` reports `temporal`, `metrics`, `jsonl-import`, and `parquet-import` in the health endpoint when enabled.
- 184 total tests (112 integration + 72 workspace unit tests).

### Dependencies

- Bumped grafeo-engine and grafeo-common to **0.5.24**.

## [0.4.7] - 2026-03-14

### Added

- **Memory usage endpoint**: `GET /admin/{db}/memory` returns a hierarchical breakdown of memory usage across store (nodes, edges, properties), indexes (adjacency, label, property, vector, text), MVCC versioning, caches (parsed/optimized plan cache), string pools (label/type registries), and buffer manager regions.
- **Named graph endpoints**: manage sub-graphs within a database, distinct from databases themselves.
  - `GET /db/{name}/graphs`: list all named graphs in a database.
  - `POST /db/{name}/graphs`: create a named graph (`{"name": "..."}`).
  - `DELETE /db/{name}/graphs/{graph}`: drop a named graph.
- **`grafeo-file` feature**: forwards the engine's single-file `.grafeo` database format through the feature chain (included in `storage` profile); enables `GrafeoDB::save("mydb.grafeo")` for DuckDB-style single-file databases with sidecar WAL.
- **5 new unit tests**: memory usage (default DB, not found), named graph CRUD (list empty, create/drop lifecycle, not found).
- **4 new integration tests**: memory usage endpoint (success, 404), named graph CRUD (full lifecycle, 404).
- **OpenAPI**: memory usage, named graph list/create/drop endpoints documented; `CreateGraphRequest` and `GraphListResponse` schemas added.

### Changed

- Engine query compliance fixes (transparent to server): `SUM()` on empty set returns NULL, `CASE WHEN` with NULL correctly falls through, `SESSION SET SCHEMA`/`GRAPH` are independent per ISO/IEC 39075, `COUNT(*)` parsing, `CALL subquery` variable scope, correlated `EXISTS` via semi-join.
- `storage` feature group now includes `grafeo-file` alongside `parallel`, `wal`, `spill`, `mmap`.
- `detect_features()` reports `grafeo-file` in health endpoint when enabled.
- 164 total tests (92 integration + 72 workspace unit tests).

### Dependencies

- Bumped grafeo-engine and grafeo-common to **0.5.21** (single-file `.grafeo` format, DDL schema persistence, memory introspection API, named graph WAL/snapshot persistence, LOAD DATA multi-format import, graph type enforcement, query introspection functions, snapshot v3 format, C#/Dart bindings, 1300+ spec tests).

## [0.4.6] - 2026-03-08

### Added

- **Cache stats endpoint**: `GET /admin/{db}/cache` returns query plan cache statistics (parsed/optimized sizes, hit/miss counts, hit rates, invalidation count).
- **Cache clear endpoint**: `POST /admin/{db}/cache/clear` manually clears the query plan cache (forces re-parsing and re-optimization).
- **GQLSTATUS in HTTP responses**: non-success GQLSTATUS codes (per ISO/IEC 39075) included in `QueryResponse` JSON as `gql_status` field; omitted for standard success (`"00000"`).

### Changed

- **ZonedDatetime support**: new `Value::ZonedDatetime` variant encoded across all transports:
  - HTTP: `{"$datetime": "2024-06-15T10:30:00+05:30"}`.
  - GWP: native `ZonedDateTime` with date, time, offset components.
  - Bolt: native `DateTime` with seconds, nanoseconds, tz_offset_seconds.
- **SPARQL regex support**: `sparql` feature now enables `grafeo-engine/regex` for SPARQL FILTER regex functions.
- Fixed duplicate `gwp`/`bolt` feature keys in workspace Cargo.toml (merged transport and tier definitions).
- `Session::begin_tx()` renamed to `begin_transaction()` (engine API change).
- `QueryResult` gains `gql_status` field (GQLSTATUS code per ISO/IEC 39075).

### Dependencies

- Bumped grafeo-engine and grafeo-common to **0.5.16** (EXPLAIN/PROFILE statements, LOAD CSV, Cypher DDL, savepoints, correlated EXISTS subqueries, subpath variable binding, temporal map constructors, relationship WHERE clause, plan cache invalidation, SPARQL params fix).

## [0.4.5] - 2026-02-28

### Added

- **Bolt ROUTE message**: Neo4j driver cluster discovery via ROUTE (0x66) with single-server routing table (WRITE + READ + ROUTE roles). `GrafeoBackend::with_advertise_addr()` configures the address returned in routing responses.
- **Bolt TLS support**: `boltr` crate now supports TLS via `tokio-rustls` (feature: `tls`). `TlsConfig::from_pem()` for certificate loading, `BoltServer::tls()` builder method. `grafeo-boltr` `serve()` reads `tls_cert`/`tls_key` from `BoltrOptions` and wraps connections transparently.
- **Bolt TELEMETRY message**: Bolt 5.4+ driver telemetry (0x54) acknowledged with SUCCESS (no-op).
- **Bolt bookmark utilities**: `extract_bookmarks()` helper in `boltr` to parse bookmarks from Bolt extra dicts. Bookmarks are already passthrough-functional via `begin_transaction`/`execute` extra dicts.
- **2 new Bolt integration tests**: database switching via `db` extra field, multi-language dispatch via `language` extra field (Cypher + SPARQL).

### Changed

- **GWP 0.1.6 migration (breaking)**: migrated from flat Database model to GQL Catalog hierarchy (Schema → Graph → Graph Type). Single `"default"` schema maps Grafeo's database namespace. New catalog methods: `list_schemas`, `list_graphs`, `create_graph`, `drop_graph`, `get_graph_info`, plus graph type stubs. `ResultHeader` now includes `ordered: false`. `TypeDescriptor` gains precision, scale, min/max length, max cardinality, is_group, is_open, duration_qualifier, component_types fields.
- **Multi-language dispatch in GWP**: `GrafeoSession` tracks `language` field; `execute` routes through `QueryService::dispatch()` for language-specific execution; `reset_session` clears language. Same extension mechanism as Bolt (`{"language": "sparql"}`).
- 96 integration tests (85 default + 11 Bolt), 131 total with workspace unit tests.

### Dependencies

- Bumped grafeo-engine and grafeo-common to **0.5.10** (bidirectional BFS, compact properties, skip index, union graph improvements).
- Bumped boltr to **0.1.1** (ROUTE, TELEMETRY, TLS, bookmark utilities, state machine update).
- Bumped gwp to **0.1.6** (GQL Catalog model: schemas, graphs, graph types).

## [0.4.4] - 2026-02-22

### Added

- **BoltR protocol** (`grafeo-boltr`): Bolt v5.x wire-compatible binary protocol for Neo4j driver connectivity.
  - Pure-Rust `boltr` crate: PackStream encoding/decoding, chunked framing, 15 Bolt message types, connection state machine, handshake (v5.1 to v5.4), server framework with `BoltBackend` trait, client module for testing.
  - `grafeo-boltr` adapter: `GrafeoBackend` implementing `BoltBackend` for grafeo-engine, value encoding (grafeo_common::Value ↔ BoltValue), auth bridging (AuthProvider → AuthValidator).
  - Grafeo extension: multi-language queries via RUN extra dict (`{"language": "sparql"}`).
  - Server info in HELLO response: `{"server": "GrafeoDB/0.4.4"}`.
  - `--bolt-port` CLI flag / `GRAFEO_BOLT_PORT` env var (default: 7687).
  - `--bolt-max-sessions` CLI flag / `GRAFEO_BOLT_MAX_SESSIONS` env var (default: 0 = unlimited).
  - Idle session reaping via `--session-ttl` (shared with HTTP/GWP).
  - Auth support: bearer and basic auth via Bolt HELLO/LOGON (feature: `auth`).
  - Shutdown signal integration (graceful Ctrl-C handling).
- **`bolt` feature flag**: enables Bolt v5 transport (`dep:grafeo-boltr`).
- **`boltr` feature tier**: HTTP + Bolt + Studio + all-languages + storage + algos (swaps GWP for Bolt).
- **`QueryService::dispatch()`**: public method for transport crates to use centralized language dispatch on their own engine sessions.
- **9 new Bolt integration tests**: connect/authenticate, execute query, transaction commit/rollback, reset from failed, query with parameters, health feature detection, multiple queries per session, server info inspection.
- **boltr client module** (feature: `client`): `BoltSession` and `BoltConnection` for integration testing.

### Changed

- GWP default port changed from 7687 to **7688** (`GRAFEO_GWP_PORT=7687` restores previous behavior).
- BoltR takes standard Bolt port **7687** (Neo4j driver default).
- GWP added to `default` feature tier (was HTTP + Studio only, now HTTP + GWP + Studio).
- `full` tier now includes all 3 protocols: HTTP + GWP + Bolt.
- Renamed `crates/grafeo-bolt/` → `crates/grafeo-boltr/` (package: `grafeo-boltr`).
- `auth` and `tls` features now forward to `grafeo-boltr?/auth` and `grafeo-boltr?/tls`.
- Standalone mode supports any combination of GWP/Bolt without HTTP.
- 94 integration tests (85 existing + 9 Bolt).

### Dependencies

- Bumped grafeo-engine and grafeo-common to 0.5.8.

## [0.4.3] - 2026-02-19

### Added

- **Admin endpoints** (HTTP + GWP): database introspection, maintenance, and index management via both REST and gRPC.
  - `GET /admin/{db}/stats`: detailed database statistics (node/edge/label/property counts, memory, disk usage).
  - `GET /admin/{db}/wal`: WAL status (enabled, path, size, record count, epoch).
  - `POST /admin/{db}/wal/checkpoint`: force WAL checkpoint (flush pending records to storage).
  - `GET /admin/{db}/validate`: database integrity validation (dangling edges, index consistency).
  - `POST /admin/{db}/index`: create property, vector, or text index.
  - `DELETE /admin/{db}/index`: drop property, vector, or text index.
- **Search endpoints** (HTTP + GWP): vector, text, and hybrid search via both REST and gRPC.
  - `POST /search/vector`: KNN vector similarity search via HNSW index (feature: `vector-index`).
  - `POST /search/text`: full-text BM25 search (feature: `text-index`).
  - `POST /search/hybrid`: combined vector + text search with rank fusion (feature: `hybrid-search`).
- **grafeo-service admin module** (`admin.rs`): transport-agnostic `AdminService` with 6 operations (database_stats, wal_status, wal_checkpoint, validate, create_index, drop_index) and 7 unit tests.
- **grafeo-service search module** (`search.rs`): transport-agnostic `SearchService` with 3 operations (vector_search, text_search, hybrid_search); feature-gated with stub fallbacks when features are disabled.
- **gwp AdminService** (gRPC): 6 RPCs: `GetDatabaseStats`, `WalStatus`, `WalCheckpoint`, `Validate`, `CreateIndex`, `DropIndex`; registered in `GqlServer::builder()`.
- **gwp SearchService** (gRPC): 3 RPCs: `VectorSearch`, `TextSearch`, `HybridSearch` with filter support; registered in `GqlServer::builder()`.
- **grafeo-gwp backend**: implemented all 10 admin/search trait methods in `GrafeoBackend`, converting between service types and gwp proto types.
- **14 new integration tests**: 10 HTTP (admin stats, not-found, WAL status, WAL checkpoint, validate, create/drop index, stats after insertion, OpenAPI paths, search vector/text error handling) + 4 GWP (admin stats, WAL status, validate, create/drop index via raw tonic proto clients).
- **OpenAPI**: admin and search endpoints fully documented with schemas (`DatabaseStats`, `WalStatusInfo`, `ValidationInfo`, `IndexDef`, `VectorSearchReq`, `TextSearchReq`, `HybridSearchReq`, `SearchHit`, `SearchResponse`) and "Admin" / "Search" tags.

### Changed

- Added `algos` feature flag forwarding for graph algorithm procedures (CALL procedures now require the `algos` feature, enabled by default and in `full` tier).
- 132 total tests (94 integration + 20 grafeo-service unit + 9 grafeo-gwp + 9 grafeo-http).

### Dependencies

- Bumped grafeo-engine and grafeo-common to 0.5.7.
- Bumped gwp to 0.1.5 (adds AdminService and SearchService gRPC definitions).

## [0.4.2] - 2026-02-18

### Changed

- **GWP TLS**: when `tls` feature is enabled, GWP (gRPC) server uses the same `--tls-cert`/`--tls-key` files as HTTP for encrypted transport.
- **GWP authentication**: when `auth` feature is enabled, GWP handshake validates credentials using the same `--auth-token`/`--auth-user`/`--auth-password` as HTTP via a `GwpAuthValidator` adapter.
- **GWP idle timeout**: GWP sessions are automatically reaped after `--session-ttl` seconds of inactivity (previously only HTTP sessions had TTL cleanup).
- **GWP max sessions**: `--gwp-max-sessions` CLI flag / `GRAFEO_GWP_MAX_SESSIONS` env var limits concurrent GWP sessions; new handshakes rejected with `RESOURCE_EXHAUSTED` when limit is reached (default: 0 = unlimited).
- **GWP graceful shutdown**: Ctrl-C now drains in-flight gRPC requests, stops the idle session reaper, and awaits GWP task completion before process exit (previously the GWP task was dropped without draining).
- **GWP health check**: `grpc.health.v1.Health` service served automatically on the GWP port via `tonic-health`.
- **GWP tracing**: structured `tracing` spans and events on all gRPC methods, including session lifecycle, query execution, transactions, and database operations.
- `AuthProvider` now derives `Clone` for cross-transport sharing.
- `grafeo-gwp` crate now has `tls` and `auth` feature flags, forwarded from the workspace `tls`/`auth` features.

### Dependencies

- Bumped grafeo-engine and grafeo-common to 0.5.6 (UNWIND/FOR clauses, SSSP procedure, full node/edge maps in RETURN, UTF-8 lexer fix, embedding model config, text index sync, SPARQL COPY/MOVE/ADD, performance improvements).
- Bumped gwp to 0.1.4 and migrated to builder pattern (`GqlServer::builder()`).

## [0.4.1] - 2026-02-16

### Added

- **Result streaming**: query responses are now encoded and sent incrementally in batches of 1000 rows, reducing peak memory from O(rows x json_size) to O(batch_size x json_size) for the encoded output.
  - `RowBatchIter` in `grafeo-service`: transport-agnostic row-batch iterator with `QueryResultExt` extension trait and `DEFAULT_BATCH_SIZE` constant.
  - `StreamingQueryBody` in `grafeo-http`: `Stream` implementation producing chunked JSON byte-identical to the previous materialized `QueryResponse` serialization.
  - Lazy `GrafeoResultStream` in `grafeo-gwp`: state-machine replacing the pre-built `Vec<ResultFrame>`; large results now produce multiple `Batch` frames (e.g., 2500 rows = 3 batches instead of 1).
- **13 new streaming unit tests**: grafeo-service (7: empty, exact multiple, partial final, larger-than-rows, size_hint, remaining, zero-floors-to-one), grafeo-http (3: empty JSON, materialized equality, multi-chunk), grafeo-gwp (3: empty frames, single batch, multi-batch).
- **8 GWP integration tests**: database lifecycle via GWP client: list, create, delete, get_info, query after create, delete-then-recreate, duplicate error, configure-after-delete error.
- **18 per-crate unit tests**: grafeo-service (6: database CRUD, name validation, metrics, language mapping), grafeo-http (6: value encoding, query response, param conversion), grafeo-gwp (6: value conversion, roundtrip, unsupported types).
- **Per-crate CI job**: matrix job in `ci.yml` running `cargo test -p <crate>` independently for grafeo-service, grafeo-http, grafeo-gwp.

### Changed

- All query endpoints (`/query`, `/cypher`, `/graphql`, `/gremlin`, `/sparql`, `/sql`, `/tx/query`) now return streaming `Response<Body>` instead of `Json<QueryResponse>`; HTTP JSON format is unchanged (backward compatible).
- Batch (`/batch`) and WebSocket (`/ws`) endpoints remain materialized (deferred).
- Per-crate unit tests and separate integration tests.

### Fixed

- **Engine close barrier**: `DatabaseManager::delete()` now explicitly drops the `Arc<DatabaseEntry>` after `close()` to ensure engine resources are fully released before filesystem cleanup.
- **Create-after-delete retry**: `DatabaseManager::create()` retries engine creation with 50ms backoff when resource contention is detected after a recent delete.
- **`gwp_health_reports_gwp_feature` test**: `spawn_server_with_gwp()` now populates `EnabledFeatures` with `"gwp"` server feature (was empty, causing health check to report no GWP).

## [0.4.0] - 2026-02-15

### Changed

- **Workspace architecture**: restructured from a single crate into a Cargo workspace with 5 member crates:
  - `grafeo-service`: transport-agnostic core: query execution, session management, database operations, metrics, auth, rate limiting, schema loading. Zero HTTP/gRPC dependencies.
  - `grafeo-http`: REST API transport adapter: axum routes, middleware (auth, rate limit, request ID), OpenAPI/Swagger, TLS, error mapping. All HTTP-specific code isolated here.
  - `grafeo-gwp`: GQL Wire Protocol transport adapter: `GqlBackend` impl, value encoding, gRPC serving. Takes `ServiceState` directly (no HTTP dependency).
  - `grafeo-studio`: embedded web UI: rust-embed static file serving, SPA routing. Independent of transport layer.
  - `grafeo-bolt`: placeholder for future Bolt v5 wire protocol (Neo4j driver compatibility).
- **Root binary crate** reduced to 3 files: `main.rs` (transport composition), `config.rs` (CLI), `lib.rs` (re-exports for tests).
- **`EnabledFeatures`** moved from compile-time `cfg!()` checks in HTTP routes to a data struct populated by the binary crate and passed through `AppState`; eliminates phantom feature flags on library crates.
- **`GrafeoBackend`** now takes `ServiceState` directly instead of `AppState`, fully decoupling GWP from HTTP.
- **`grafeo_http::serve()`** convenience function wraps `axum::serve` with `ConnectInfo<SocketAddr>`; binary crate no longer depends on axum directly.
- Version bumped to 0.4.0.
- 59 integration tests (renumbered after workspace refactor).

### Dependencies

- `gwp` dependency updated to 0.1.2, `tonic` updated to 0.14, grafeo-engine/common updated to 0.5.4.

## [0.3.0] - 2026-02-14

### Added

- **GQL Wire Protocol (GWP)**: binary gRPC wire protocol on port 7687 (feature-gated: `gwp`, default on).
  - Full `GqlBackend` implementation bridging `gwp` crate to grafeo-engine.
  - Persistent sessions with database switching via `SessionProperty::Graph`.
  - Bidirectional value conversion between `grafeo_common::Value` and `gwp::types::Value`.
  - Streaming `ResultStream` with header, row batch, and summary frames.
  - Transaction support (begin, commit, rollback) via `spawn_blocking`.
  - `--gwp-port` CLI flag / `GRAFEO_GWP_PORT` env var (default: 7687).
- **4 new integration tests**: GWP session lifecycle, query execution, transaction commit, health feature detection.
- **Dual-port serving**: HTTP on :7474 + GWP (gRPC) on :7687, sharing the same `AppState`.
- **`gwp` Docker variant**: GQL-only + GWP wire protocol, no UI, lightweight image for microservices.
- **4 Docker variants**: lite, gwp, standard (default), full.

### Changed

- GWP is introduced as an opt-in protocol alongside HTTP in this release. Once stability is proven, GWP will become the standard protocol from 0.4.x onwards, with the `gwp` Docker variant promoted to the recommended deployment for wire-protocol clients.
- Bumped version to 0.3.0.
- `gwp` added to default features and `full` preset.
- `/health` endpoint now reports `"gwp"` in server features.
- Dockerfile exposes both ports 7474 and 7687.
- 63 integration tests total (4 new GWP tests).

### Dependencies

- New dependencies: `gwp` 0.1, `tonic` 0.12 (both feature-gated).

## [0.2.4] - 2026-02-13

### Added

- **CALL procedure support**: 22+ built-in graph algorithms (PageRank, BFS, WCC, Dijkstra, Louvain, etc.) accessible via `CALL grafeo.<algorithm>() YIELD ...` through all query endpoints.
- **`POST /sql` endpoint**: SQL/PGQ convenience endpoint for Property Graph Queries with graph pattern matching and CALL procedures.
- **SQL/PGQ language dispatch**: `language: "sql-pgq"` supported in `/query` and `/batch` endpoints.
- **SQL/PGQ metrics tracking**: per-language Prometheus counters for `sql-pgq` queries.
- **8 new integration tests**: CALL procedure listing, PageRank via GQL, WCC via Cypher, unknown procedure error, SQL/PGQ endpoint, language field dispatch, OpenAPI path, metrics tracking.

### Changed

- OpenAPI description updated to mention SQL/PGQ and CALL procedures.
- 68 integration tests total.

### Dependencies

- Bumped grafeo-engine to 0.5.3, grafeo-common to 0.5.3.

## [0.2.3] - 2026-02-12

### Fixed

- **Docker `full` build**: added `g++` and `cmake` to builder stage for native C++ dependencies (`onig_sys`, `aws-lc-sys`, `ort_sys`) that require `libstdc++` at link time.

## [0.2.2] - 2026-02-12

### Added

- **Multi-variant Docker images**: three build targets: `lite` (no UI, GQL + storage only), `standard` (with UI, default features), and `full` (with UI, all features including auth and TLS).
- **Docker build fix**: corrected `Dockerfile.dockerignore` paths for current build context (was referencing parent-directory layout).

## [0.2.1] - 2026-02-11

### Added

- **Feature flags**: Cargo features for optional functionality: `auth`, `tls`, `json-schema`, `full` (enables all).
- **Authentication** (feature: `auth`): bearer token (`Authorization: Bearer <token>` / `X-API-Key`), HTTP Basic auth, constant-time comparison via `subtle`; `/health`, `/metrics`, and `/studio/` exempt from auth.
- **Rate limiting**: per-IP fixed-window rate limiter with configurable max requests and window duration; `X-Forwarded-For` aware; background cleanup of stale entries.
- **Structured logging**: `--log-format json` option for machine-parseable structured log output alongside the default human-readable `pretty` format.
- **Batch query endpoint**: `POST /batch` executes multiple queries in a single request within an implicit transaction; atomic rollback on any failure.
- **WebSocket streaming**: `GET /ws` for interactive query execution over persistent connections; JSON-tagged protocol with query, result, error, ping/pong message types; request correlation via optional `id` field.
- **TLS support** (feature: `tls`): built-in HTTPS via `rustls` with `--tls-cert` and `--tls-key` CLI options; ring crypto provider; manual accept loop preserving `ConnectInfo` for IP-based middleware.
- **CORS hardening**: deny cross-origin by default (no headers sent); explicit opt-in via `--cors-origins`; wildcard `"*"` supported with warning.
- **Request ID tracking**: `X-Request-Id` header on all responses; echoes client-provided ID or generates a UUID.
- **Apache-2.0 LICENSE file**.
- **9 new integration tests**: WebSocket query, ping/pong, bad message, auth-required WebSocket; rate limiting enforcement and disabled-when-zero; batch query tests.

### Changed

- **Route modularization**: split monolithic `routes.rs` into `routes/query.rs`, `routes/transaction.rs`, `routes/database.rs`, `routes/batch.rs`, `routes/system.rs`, `routes/websocket.rs`, `routes/helpers.rs`, `routes/types.rs`.
- **TRY DRY**: consolidated 4 near-identical query handlers into shared `execute_auto_commit`; inlined single-use batch helper; removed dead `contains` guard in system resources; extracted `total_active_sessions()` to `DatabaseManager`.
- **Build-time engine version**: `build.rs` extracts grafeo-engine version from `Cargo.lock` at compile time (`GRAFEO_ENGINE_VERSION` env var), eliminating hardcoded version strings.
- Default features changed from `["owl-schema", "rdfs-schema", "json-schema"]` to `["owl-schema", "rdfs-schema"]`; `json-schema` now opt-in.
- Authentication is now feature-gated behind `auth`; users who don't need auth get a simpler build.
- `--cors-origins` default changed from allowing the dev server origin to denying all cross-origin requests.
- 60 integration tests total (with `--features auth`), 51 without auth.

### Dependencies

- New dependencies: `futures-util` (WebSocket streams).
- New optional dependencies: `subtle` (auth), `tokio-rustls`, `rustls`, `rustls-pemfile`, `hyper`, `hyper-util` (TLS).
- New dev dependencies: `tokio-tungstenite` (WebSocket tests).

## [0.2.0] - 2026-02-08

### Added

- **Database creation options**: `POST /db` now accepts `database_type`, `storage_mode`, `options`, `schema_file`, and `schema_filename` fields.
- **Database types**: LPG (default), RDF, OWL Schema, RDFS Schema, JSON Schema.
- **Storage mode**: per-database in-memory or persistent (mixed mode supported).
- **Resource configuration**: memory limit, WAL durability mode, backward edges toggle, thread count.
- **Schema file uploads**: base64-encoded OWL/RDFS/JSON Schema files parsed and loaded on creation (feature-gated: `owl-schema`, `rdfs-schema`, `json-schema`).
- **`GET /system/resources` endpoint**: returns system RAM, allocated memory, available disk, compiled database types, and resource defaults.
- **`DatabaseMetadata`**: creation-time metadata stored alongside each database entry.
- **Studio UI: CreateDatabaseDialog**: full-form modal with database type radio group, storage mode toggle, memory slider, WAL/durability controls, backward edges toggle, thread selector, and schema file upload.
- **Studio UI: database type badges**: non-LPG databases show a type badge (RDF, OWL, RDFS, JSON) in the sidebar list.
- **9 new integration tests**: database creation with options, RDF database creation, persistent rejection without data-dir, system resources endpoint, resource allocation tracking, database info metadata, WAL durability options, invalid durability validation, OpenAPI path verification.

### Changed

- `DatabaseSummary` response now includes `database_type` field.
- `DatabaseInfoResponse` now includes `database_type`, `storage_mode`, `memory_limit_bytes`, `backward_edges`, `threads` fields.
- DatabasePanel sidebar replaced inline name+create input with "New Database" button opening CreateDatabaseDialog.

### Dependencies

- Bumped grafeo-engine to 0.4.3, grafeo-common to 0.4.3.
- New dependencies: `sysinfo` (system resource detection), `base64` (schema file decoding).
- Optional dependencies: `sophia_turtle`, `sophia_api`, `sophia_inmem` (OWL/RDFS parsing), `jsonschema` (JSON Schema validation).

## [0.1.2] - 2026-02-07

### Changed

- Version bump for Docker Hub publish retry.

### Fixed

- Docker publish workflow tag extraction.

## [0.1.1] - 2026-02-07

### Changed

- Improved metrics module with expanded Prometheus-compatible output.
- Refined error types and auth middleware.
- Updated integration tests for multi-database support.

### Fixed

- Switched from path dependencies to crates.io versions (grafeo-engine 0.4.0, grafeo-common 0.4.0).
- Dockerfile updated to work without engine source in build context.
- ESLint config added for client (`client/eslint.config.js`).
- Rust build and clippy lint fixes.
- Code formatting (`cargo fmt`).

## [0.1.0] - 2026-02-07

Initial release.

### Added

- **HTTP API** (axum) with JSON request/response on port 7474.
  - `POST /query`: auto-commit query execution.
  - `POST /cypher`: Cypher convenience endpoint.
  - `POST /graphql`: GraphQL convenience endpoint.
  - `POST /gremlin`: Gremlin convenience endpoint.
  - `POST /sparql`: SPARQL convenience endpoint.
  - `POST /tx/begin`, `/tx/query`, `/tx/commit`, `/tx/rollback`: explicit transactions via `X-Session-Id` header.
  - `GET /health`: server health check with version and uptime.
  - `GET /metrics`: Prometheus-compatible metrics endpoint.
- **Multi-database support**.
  - `GET /db`: list all databases.
  - `POST /db`: create a named database.
  - `DELETE /db/{name}`: delete a database.
  - `GET /db/{name}`: database info.
  - `GET /db/{name}/stats`: detailed statistics (memory, disk, counts).
  - `GET /db/{name}/schema`: labels, edge types, property keys.
  - Default database always exists and cannot be deleted.
  - Persistent mode auto-discovers existing databases on startup.
  - Migration from single-file to multi-database directory layout.
- **Multi-language query dispatch**: GQL (default), Cypher, GraphQL, Gremlin, SPARQL.
- **Session management**: DashMap-based concurrent session registry with configurable TTL and background cleanup.
- **Bearer token authentication**: optional `GRAFEO_AUTH_TOKEN` env var, exempt endpoints (`/health`, `/studio/`).
- **Per-query timeouts**: global `GRAFEO_QUERY_TIMEOUT` with per-request override via `timeout_ms`.
- **Request ID tracking**: `X-Request-Id` header on all responses.
- **Embedded web UI** (rust-embed) at `/studio/`.
  - CodeMirror 6 query editor with multi-language syntax highlighting.
  - Tabbed query sessions with history.
  - Table view for query results.
  - Graph visualization (Sigma.js + Graphology) with force-directed layout.
  - Node detail panel for inspecting properties.
  - Database sidebar with create/delete/select.
  - Keyboard shortcuts with help overlay.
  - Status bar with connection info and timing.
- **OpenAPI documentation** (utoipa + Swagger UI) at `/api/docs/`.
- **Configuration** via CLI args and `GRAFEO_*` environment variables.
  - `--host`, `--port`, `--data-dir`, `--session-ttl`, `--cors-origins`, `--query-timeout`, `--auth-token`, `--log-level`.
- **Docker support**.
  - 3-stage Dockerfile: Node (UI build) -> Rust (binary build) -> debian-slim (runtime).
  - Multi-arch images (amd64, arm64) published to Docker Hub.
  - docker-compose.yml for quick start.
- **CI/CD** (GitHub Actions).
  - `ci.yml`: fmt, clippy, docs, test (3 OS), security audit, client lint/build, Docker build.
  - `publish.yml`: Docker Hub publish on `v*` tags.
- **Pre-commit hooks** (prek): fmt, clippy, deny, typos.
- **Integration test suite**: health, query, Cypher, transactions, multi-database CRUD, error cases, UI redirect, auth.

---

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
