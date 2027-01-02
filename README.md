<picture>
  <source media="(max-width: 556px) and (prefers-color-scheme: dark), (min-width: 768px) and (max-width: 844px) and (prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/GrafeoDB/grafeo-server/main/.github/readme/header-narrow-dark.svg">
  <source media="(max-width: 556px), (min-width: 768px) and (max-width: 844px)" srcset="https://raw.githubusercontent.com/GrafeoDB/grafeo-server/main/.github/readme/header-narrow-light.svg">
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/GrafeoDB/grafeo-server/main/.github/readme/header-dark.svg">
  <img alt="Grafeo server: Grafeo as a server: REST, GQL Wire Protocol and Bolt in one Rust binary." src="https://raw.githubusercontent.com/GrafeoDB/grafeo-server/main/.github/readme/header-light.svg" width="100%">
</picture>

[![CI](https://github.com/GrafeoDB/grafeo-server/actions/workflows/ci.yml/badge.svg)](https://github.com/GrafeoDB/grafeo-server/actions/workflows/ci.yml)
[![codecov](https://codecov.io/gh/GrafeoDB/grafeo-server/graph/badge.svg)](https://codecov.io/gh/GrafeoDB/grafeo-server)
[![Docker standard](https://img.shields.io/docker/v/grafeo/grafeo-server/latest?label=standard&logo=docker)](https://hub.docker.com/r/grafeo/grafeo-server)
[![Docker gwp](https://img.shields.io/docker/v/grafeo/grafeo-server/gwp?label=gwp&logo=docker)](https://hub.docker.com/r/grafeo/grafeo-server)
[![Docker bolt](https://img.shields.io/docker/v/grafeo/grafeo-server/bolt?label=bolt&logo=docker)](https://hub.docker.com/r/grafeo/grafeo-server)
[![Docker full](https://img.shields.io/docker/v/grafeo/grafeo-server/full?label=full&logo=docker)](https://hub.docker.com/r/grafeo/grafeo-server)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

Graph database server for the [Grafeo](https://github.com/GrafeoDB/grafeo) engine. Provides REST API, embedded web UI, GQL Wire Protocol (gRPC), and Bolt v5.x wire protocol access to Grafeo's multi-language query engine.

Pure Rust, single binary. Available in four tiers to match different deployment needs.

## Quick Start

### Docker Hub

```bash
# Standard: HTTP + Studio UI, all query languages
docker run -p 7474:7474 -e GRAFEO_AUTH_TOKEN=my-secret-token grafeo/grafeo-server

# With persistent storage
docker run -p 7474:7474 -e GRAFEO_AUTH_TOKEN=my-secret-token -v grafeo-data:/data grafeo/grafeo-server
```

The images listen on `0.0.0.0`, so they refuse to start without credentials: set `GRAFEO_AUTH_TOKEN` (or `GRAFEO_AUTH_USER` and `GRAFEO_AUTH_PASSWORD`), or `GRAFEO_ALLOW_UNAUTHENTICATED=true` to accept unauthenticated access (for a trusted network only). With a token alone, the Studio asks for the token when it opens; with a user and password, the browser asks for the login.

Four image tiers are available. Sizes are the compressed download for amd64.

| Tier         | Tag                    | Transport         | Languages   | AI/Search   | Points | Web UI | Image (incl. Debian slim) |
| ------------ | ---------------------- | ----------------- | ----------- | ----------- | ------ | ------ | ------------------------- |
| **gwp**      | `grafeo-server:gwp`    | GWP (gRPC :7688)  | GQL         | No          | No     | No     | ~37.8 MB |
| **bolt**     | `grafeo-server:bolt`   | Bolt v5 (:7687)   | Cypher, GQL | No          | No     | No     | ~37.2 MB |
| **standard** | `grafeo-server:latest` | HTTP (:7474); GWP with `--gwp` | All 6 | No     | Yes    | Studio | ~49.6 MB |
| **full**     | `grafeo-server:full`   | HTTP + GWP + Bolt | All 6       | Yes + embed | Yes    | Studio | ~54.4 MB |

The gwp and bolt images are built without the `spatial` feature, so `point()`, `distance()` and `withinBBox()` fail there with `GRAFEO-Q004`. Every image includes authentication.

```bash
# GWP: gRPC wire protocol, GQL only
docker run -p 7688:7688 -e GRAFEO_AUTH_TOKEN=my-secret-token grafeo/grafeo-server:gwp

# Bolt: Neo4j-compatible wire protocol, Cypher
docker run -p 7687:7687 -e GRAFEO_AUTH_TOKEN=my-secret-token grafeo/grafeo-server:bolt

# Full: everything, including AI, TLS and schemas, with GWP and Bolt next to HTTP
docker run -p 7474:7474 -p 7687:7687 -p 7688:7688 -e GRAFEO_AUTH_TOKEN=my-secret-token grafeo/grafeo-server:full
```

The images take their settings from the environment: `GRAFEO_HOST=0.0.0.0` and `GRAFEO_DATA_DIR=/data` in every image, `GRAFEO_PORT=7474` in the standard and full images, and `GRAFEO_GWP=true` and `GRAFEO_BOLT=true` in the full image (set one to `false` to close that port). Arguments to `docker run` add to these settings, so `docker run ... grafeo/grafeo-server --read-only` still listens on `0.0.0.0` and keeps `/data`. `/data` is a volume, and with `GRAFEO_DATA_DIR` set the `default` database is persistent: mount a named volume (`-v grafeo-data:/data`) to keep it when the container is replaced.

The healthcheck of the standard and full images calls `/health` on `GRAFEO_PORT` (over HTTPS when the server has a certificate), so change the HTTP port with `-e GRAFEO_PORT=8080`, not `--port 8080`, or the container reports unhealthy. The gwp and bolt images check that `GRAFEO_GWP_PORT` or `GRAFEO_BOLT_PORT` accepts a connection.

Each release is also tagged with its version: `grafeo-server:<version>` for standard and `<version>-gwp`, `<version>-bolt` and `<version>-full` for the others (for example `grafeo-server:0.6.5-full`).

See [grafeo/grafeo-server on Docker Hub](https://hub.docker.com/r/grafeo/grafeo-server) for all available tags.

### Docker Compose

```bash
GRAFEO_AUTH_TOKEN=my-secret-token docker compose up -d
```

`docker-compose.yml` runs the published `grafeo/grafeo-server:latest` with a named `grafeo-data` volume. It forwards `GRAFEO_AUTH_TOKEN`, `GRAFEO_AUTH_USER`, `GRAFEO_AUTH_PASSWORD` and `GRAFEO_ALLOW_UNAUTHENTICATED` from the shell or a `.env` file. To run a local build, `docker build -t grafeo/grafeo-server:latest .` first.

The server is available at `http://localhost:7474`. Web UI at `http://localhost:7474/studio/`, which asks for the token.

### From source

```bash
# Build the web UI first: the server embeds client/dist at compile time
cd client && npm ci && npm run build && cd ..

# Build and run (default: HTTP + Studio + all languages)
cargo run -- --data-dir ./data

# Or in-memory mode for quick experimentation
cargo run
```

Building needs Rust 1.100.0 or newer, `protoc` (the Protocol Buffers compiler, for GWP) and, for the web UI, Node.js 20.19+ or 22.12+ (Vite 8). The default build fails without `client/dist`; an empty folder (`mkdir -p client/dist`) builds a server whose `/studio/` answers 404. From source the server listens on `127.0.0.1` only. To serve other machines, pass `--host 0.0.0.0` with credentials (see [Authentication](#authentication)).

## API

A server with credentials (as the Docker quick start sets) answers 401 to every API request below without them; only `/health` and `/ready` answer without. Send the token as `-H "Authorization: Bearer $GRAFEO_AUTH_TOKEN"` (or `-H "X-API-Key: $GRAFEO_AUTH_TOKEN"`), or the `--auth-user` and `--auth-password` login as `-u user:password`. The first example shows the header; the others leave it out. A server from source on loopback without credentials needs none.

### Query (auto-commit)

```bash
# GQL (default)
curl -X POST http://localhost:7474/query \
  -H "Authorization: Bearer $GRAFEO_AUTH_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"query": "INSERT (:Person {name: '\''Alice'\'', age: 30})"}'

curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "MATCH (p:Person) RETURN p.name, p.age"}'

# Cypher
curl -X POST http://localhost:7474/cypher \
  -H "Content-Type: application/json" \
  -d '{"query": "MATCH (n) RETURN count(n)"}'

# GraphQL
curl -X POST http://localhost:7474/graphql \
  -H "Content-Type: application/json" \
  -d '{"query": "{ Person { name age } }"}'

# Gremlin
curl -X POST http://localhost:7474/gremlin \
  -H "Content-Type: application/json" \
  -d '{"query": "g.V().hasLabel('\''Person'\'').values('\''name'\'')"}'

# SQL/PGQ
curl -X POST http://localhost:7474/sql \
  -H "Content-Type: application/json" \
  -d '{"query": "CALL grafeo.procedures() YIELD name, description"}'

# SPARQL (operates on the RDF triple store, separate from the property graph)
curl -X POST http://localhost:7474/sparql \
  -H "Content-Type: application/json" \
  -d '{"query": "PREFIX foaf: <http://xmlns.com/foaf/0.1/> PREFIX ex: <http://example.org/> INSERT DATA { ex:alice a foaf:Person . ex:alice foaf:name \"Alice\" }"}'

curl -X POST http://localhost:7474/sparql \
  -H "Content-Type: application/json" \
  -d '{"query": "PREFIX foaf: <http://xmlns.com/foaf/0.1/> SELECT ?name WHERE { ?p a foaf:Person . ?p foaf:name ?name }"}'
```

`/query`, `/batch` and the WebSocket take a `language` field: `gql` (the default), `cypher`, `graphql`, `gremlin`, `sparql` or `sql-pgq` (also `sql`), in any case. Any other name is a 400 that lists these. Bolt (the `language` key of RUN's extra, Cypher when it is absent) and GWP (the `language` session parameter) refuse it the same way.

A write that conflicts with a concurrent transaction is a 409 `conflict` with the reason, on the statement or on `/tx/commit`; nothing of the transaction took effect, so run it again. A failed commit ends the transaction.

A statement that writes also returns a `counters` object saying what it changed (`nodes_created`, `nodes_deleted`, `edges_created`, `edges_deleted`, `properties_set`, `labels_added`, `labels_removed`). Reads leave it out. GWP puts the same numbers in `ResultSummary.counters`.

```bash
curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "INSERT (:Person {name: '\''Alix'\''})-[:KNOWS]->(:Person {name: '\''Gus'\''})"}'
# "counters": {"nodes_created": 2, "nodes_deleted": 0, "edges_created": 1, "edges_deleted": 0,
#              "properties_set": 2, "labels_added": 2, "labels_removed": 0}
```

`params` is a JSON object read as Grafeo's bindings read one: plain JSON values, and a tagged object for the types JSON has no literal for. Results use the same tags: `{"$point": {"crs": "wgs-84", "longitude": 4.9041, "latitude": 52.3676}}` (`height` in 3D, `x`, `y`, `z` for `cartesian` and `cartesian-3d`; a parameter may give `srid` 4326, 4979, 7203 or 9157 for `crs`), `{"$timestamp_us": 1705314600000000}`, `{"$date": "2024-01-15"}`, `{"$time": ...}`, `{"$duration": ...}`, `{"$zoned_datetime": ...}`, `{"$decimal": "1.50"}`, `{"$bytes": "AQID/w=="}` (base64), `{"$float": "NaN"}` (also `Infinity` and `-Infinity`) and `{"$term": {"type": "uri", "value": ...}}` (an RDF term). Results also give a path as `{"$path": {"nodes": [...], "edges": [...]}}` and the counters as `{"$gcounter": {...}}` and `{"$pncounter": {"pos": {...}, "neg": {...}}}`. Every response also lists the statement's `warnings` (`code`, `kind`, `message`), empty when there are none.

An integer parameter is exact from `i64::MIN` to `u64::MAX` (a DECIMAL above `i64::MAX`); one outside that range arrives as a FLOAT64, so send it as `{"$decimal": "..."}` to keep every digit.

```bash
curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "RETURN $where AS here, [1] + [2] AS joined", "params": {"where": {"$point": {"x": 5, "y": 52, "srid": 4326}}}}'
# "rows": [[{"$point": {"crs": "wgs-84", "latitude": 52.0, "longitude": 5.0}}, [1, 2]]],
# "warnings": [{"code": "01X02", "kind": "deprecation", "message": "..."}]
```

A query past `--query-timeout` stops and answers 504 `timeout`.

### Databases

A server starts with the `default` database, which is persistent when `--data-dir` is set. `POST /db` creates another one, in memory unless the request sets `"storage_mode": "persistent"` (which needs `--data-dir`). A query picks a database with its `database` field.

```bash
# In memory (the default)
curl -X POST http://localhost:7474/db \
  -H "Content-Type: application/json" \
  -d '{"name": "scratch"}'

# Persistent, stored under --data-dir
curl -X POST http://localhost:7474/db \
  -H "Content-Type: application/json" \
  -d '{"name": "sales", "storage_mode": "persistent"}'
# {"name": "sales", "node_count": 0, "edge_count": 0, "persistent": true, "database_type": "lpg"}

# Query it
curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "MATCH (n) RETURN count(n)", "database": "sales"}'
```

`storage_mode` and `database_type` sit beside `name`, not inside `options` (where they are ignored), and take the values as written here: `storage_mode` is `InMemory` or `Persistent`, `database_type` is `Lpg` (the default), `Rdf`, `OwlSchema`, `RdfsSchema` or `JsonSchema`. The last three take a base64 `schema_file` and need the build features of the same name (in the full build). `options` sets `memory_limit_bytes`, `wal_enabled`, `wal_durability` (`sync`, `batch`, `adaptive` or `nosync`), `backward_edges`, `spill_path` and `section_tiers`. `GET /system/resources` shows the defaults and whether persistent storage is available.

| Route | Purpose |
|-------|---------|
| `GET /db` | List databases |
| `POST /db` | Create a database |
| `GET /db/{name}` | Type, storage mode, WAL and version of a database |
| `DELETE /db/{name}` | Drop a database and its data (not `default`) |
| `GET /db/{name}/stats` | Node, edge, label and property counts, memory and disk bytes |
| `GET /db/{name}/schema` | Labels, edge types and property keys |
| `GET`, `POST /db/{name}/graphs`; `DELETE /db/{name}/graphs/{graph}` | Named graphs (`{"name": "q3"}`) |
| `GET`, `POST /db/{name}/schemas`; `DELETE /db/{name}/schemas/{schema}` | Schemas (`{"name": "s1"}`) |
| `POST /db/{name}/import/tsv` | Import an edge list (`{"data": "1\t2\n2\t3", "edge_type": "LINKS"}`) |
| `POST /db/{name}/upsert/nodes`, `POST /db/{name}/upsert/edges` | [Upserts](#upserts) |
| `GET`, `POST /db/{name}/sparql` | SPARQL 1.1 Protocol |
| `GET`, `PUT`, `POST`, `DELETE`, `HEAD /db/{name}/graph-store` | SPARQL 1.1 Graph Store HTTP Protocol |

### Graph Algorithms (CALL Procedures)

All query endpoints support `CALL` procedures for 22+ built-in graph algorithms:

```bash
# List all available algorithms
curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "CALL grafeo.procedures() YIELD name, description"}'

# PageRank
curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "CALL grafeo.pagerank({damping: 0.85}) YIELD node_id, score"}'

# Connected components via Cypher
curl -X POST http://localhost:7474/cypher \
  -H "Content-Type: application/json" \
  -d '{"query": "CALL grafeo.connected_components() YIELD node_id, component_id"}'
```

Available algorithms include: PageRank, BFS, DFS, Dijkstra, Bellman-Ford, Connected Components, Strongly Connected Components, Louvain, Label Propagation, Betweenness/Closeness/Degree Centrality, Clustering Coefficient, Topological Sort, Kruskal, Prim, Max Flow, Min-Cost Flow, Articulation Points, Bridges, K-Core and more.

### Admin

Database introspection, maintenance, and index management. Available via both HTTP and GWP (gRPC).

```bash
# Database statistics (node/edge/label/property counts, memory, disk)
curl http://localhost:7474/admin/default/stats

# WAL status
curl http://localhost:7474/admin/default/wal

# Force WAL checkpoint
curl -X POST http://localhost:7474/admin/default/wal/checkpoint

# Database integrity validation
curl http://localhost:7474/admin/default/validate

# Create a property index (on a property key, for every label)
curl -X POST http://localhost:7474/admin/default/index \
  -H "Content-Type: application/json" \
  -d '{"type": "property", "property": "name"}'
# {"created": true}

# Drop an index (the body names it as the create did)
curl -X DELETE http://localhost:7474/admin/default/index \
  -H "Content-Type: application/json" \
  -d '{"type": "property", "property": "name"}'
# {"dropped": true}

# Query plan cache statistics
curl http://localhost:7474/admin/default/cache

# Clear the query plan cache
curl -X POST http://localhost:7474/admin/default/cache/clear

# Compact: checkpoint a persistent database and drop old versions
curl -X POST http://localhost:7474/admin/default/compact
# {"compacted": true, "checkpointed": true, "versions_collected": 12, "duration_ms": 3}
```

Compaction needs the database to itself (409 while a transaction or another request holds it). It keeps the database as it is (one store that takes writes, with every write logged) and works in every build.

`POST /admin/{db}/reload-eligible` (bring spilled sections back into RAM) takes an optional body, `{"target_fraction": 0.7}`; without one the fraction defaults to 0.7.

### Search

Vector, text, and hybrid search endpoints. Require the corresponding engine features (`vector-index`, `text-index`, `hybrid-search`), available in the full tier. Each search needs an index on the label and property it reads; `database` picks a database (default: `default`).

```bash
# Nodes to search
curl -X POST http://localhost:7474/query \
  -H "Content-Type: application/json" \
  -d '{"query": "INSERT (:Doc {body: '\''graph database server'\'', embedding: vector([0.1, 0.2, 0.3])}), (:Doc {body: '\''vector search'\'', embedding: vector([0.9, 0.1, 0.0])})"}'

# Vector index (HNSW): label, property, and optionally dimensions, metric, m, ef_construction
curl -X POST http://localhost:7474/admin/default/index \
  -H "Content-Type: application/json" \
  -d '{"type": "vector", "label": "Doc", "property": "embedding", "dimensions": 3, "metric": "cosine"}'

# Text index (BM25)
curl -X POST http://localhost:7474/admin/default/index \
  -H "Content-Type: application/json" \
  -d '{"type": "text", "label": "Doc", "property": "body"}'

# Vector similarity search (KNN); "ef" sets the search beam
curl -X POST http://localhost:7474/search/vector \
  -H "Content-Type: application/json" \
  -d '{"label": "Doc", "property": "embedding", "query_vector": [0.1, 0.2, 0.3], "k": 10}'
# {"hits": [{"node_id": 0, "score": 0.0}, {"node_id": 1, "score": 0.675...}]}

# Full-text BM25 search
curl -X POST http://localhost:7474/search/text \
  -H "Content-Type: application/json" \
  -d '{"label": "Doc", "property": "body", "query": "graph database", "k": 10}'

# Hybrid search (vector + text with rank fusion); query_vector is optional
curl -X POST http://localhost:7474/search/hybrid \
  -H "Content-Type: application/json" \
  -d '{"label": "Doc", "text_property": "body", "vector_property": "embedding", "query_text": "graph database", "query_vector": [0.1, 0.2, 0.3], "k": 10}'
```

### Batch Queries

Execute multiple queries atomically in a single request. All queries run within an implicit transaction: if any query fails, the entire batch is rolled back.

```bash
curl -X POST http://localhost:7474/batch \
  -H "Content-Type: application/json" \
  -d '{
    "queries": [
      {"query": "INSERT (:Person {name: '\''Alice'\''})"},
      {"query": "INSERT (:Person {name: '\''Bob'\''})"},
      {"query": "MATCH (p:Person) RETURN p.name"}
    ]
  }'
```

### Upserts

Create or update many nodes or edges by a key property in one all-or-nothing statement. Rows are plain JSON objects, and a date or another typed value is tagged as in a query parameter (`{"$date": "2026-12-01"}`). A node row with no value for the key is skipped, and so is an edge row whose `src` or `dst` matches no node; `skipped_rows` lists their indexes. Add `"graph": "name"` to write into a named graph (404 if it does not exist). The body is limited by `GRAFEO_MAX_BODY_SIZE`.

```bash
# Nodes: labels, rows (the key defaults to `id`, set `key` to change it)
curl -X POST http://localhost:7474/db/default/upsert/nodes \
  -H "Content-Type: application/json" \
  -d '{"labels": ["Person"], "rows": [{"id": 1, "name": "Alix"}, {"id": 2, "name": "Gus"}]}'
# {"created": 2, "updated": 0, "skipped": 0, "skipped_rows": []}

# Edges: edge_type, rows with id, src and dst (the key values of the end nodes)
curl -X POST http://localhost:7474/db/default/upsert/edges \
  -H "Content-Type: application/json" \
  -d '{"edge_type": "KNOWS", "rows": [{"id": "k1", "src": 1, "dst": 2, "since": 2020}]}'
```

### Transactions

```bash
# Begin transaction
SESSION=$(curl -s -X POST http://localhost:7474/tx/begin | jq -r .session_id)

# Execute within transaction
curl -X POST http://localhost:7474/tx/query \
  -H "Content-Type: application/json" \
  -H "X-Session-Id: $SESSION" \
  -d '{"query": "INSERT (:Person {name: '\''Bob'\''})"}'

# Commit
curl -X POST http://localhost:7474/tx/commit \
  -H "X-Session-Id: $SESSION"

# Or rollback
curl -X POST http://localhost:7474/tx/rollback \
  -H "X-Session-Id: $SESSION"
```

### Change Feed, Sync and Replication

Builds with the `sync` feature expose a change feed and a push endpoint for offline-first clients and replicas.

- `GET /db/{name}/changes?since=<epoch>&limit=<n>` pulls change events. An epoch is never split across responses. The response's `server_epoch` is the cursor: every event up to it has been returned, so resume with `since = server_epoch + 1` and keep the larger of your stored cursor and the new one. When a response is cut at `limit`, `server_epoch` is the epoch of its last event.
- `POST /db/{name}/sync` applies a client changeset with last-write-wins conflict resolution; changes the engine rejects are listed in `conflicts`.
- `GET /db/{name}/changes/stream` (SSE) and a `subscribe` message on the WebSocket push live events after the history from `since`. A stream that cannot go on ends with a terminal event: `lagged` (the subscriber fell behind; it carries `{"skipped": n, "since": e}`, so reconnect with `since=e`) or `error` (a failed history read, or the database was dropped, restored, compacted or replaced). The WebSocket sends the same two as `error` messages (`lagged`, `closed`) and stays open.
- A replica (a server following a primary) rejects writes over HTTP with 503 `replica_mode`, including client `POST /db/{name}/sync`. It applies the primary's changes itself; queries, search and the change feed stay available.

### WebSocket

Connect to `ws://localhost:7474/ws` for interactive query execution over a persistent connection. Messages use a JSON-tagged protocol:

```json
// Client → Server: query
{"type": "query", "id": "q1", "query": "MATCH (n) RETURN n", "language": "cypher", "database": "default"}

// Server → Client: result
{"type": "result", "id": "q1", "columns": [...], "rows": [...], "execution_time_ms": 1.2}

// Client → Server: ping
{"type": "ping"}

// Server → Client: pong
{"type": "pong"}
```

The `id` field is optional and echoed back for request/response correlation.

### GQL Wire Protocol (GWP)

The gwp, standard and full builds include a gRPC-based binary wire protocol on port 7688, fully aligned with the GQL type system (ISO/IEC 39075). The gwp image always serves it; next to HTTP it opens only with `--gwp` (`GRAFEO_GWP=true`), which the full image sets. Use the [`gwp`](https://crates.io/crates/gwp) (0.5.2) Rust client or any gRPC client.

With authentication on, the handshake carries the credentials: the token as a bearer token, or the `--auth-user` and `--auth-password` login as basic credentials (`Method::Basic(BasicAuth { username, password })`). Without credentials on the server, `conn.create_session()` opens a session.

```rust
use gwp::client::GqlConnection;
use gwp::proto::{AuthCredentials, auth_credentials::Method};
use std::collections::HashMap;

let conn = GqlConnection::connect("http://localhost:7688").await?;
let mut session = conn
    .create_session_with_credentials(AuthCredentials {
        method: Some(Method::BearerToken("my-secret-token".to_owned())),
    })
    .await?;

let mut cursor = session.execute(
    "MATCH (n:Person) RETURN n.name",
    HashMap::new(),
).await?;

let rows = cursor.collect_rows().await?;
session.close().await?;
```

A session follows ISO/IEC 39075: it works in one database, `default` unless the `_database` session parameter names another (`session.set_parameter("_database", "sales")`), and the graph and schema are session state inside that database (`session.set_graph("q3")` selects a named graph, as `SESSION SET GRAPH` does). Setting the graph or schema and resetting the session keep an open transaction; switching `_database` while a transaction is open is refused with GQLSTATUS `25G01`, since a transaction cannot span two databases. The catalog service (`session.catalog()`) shows the session database's schemas and graphs, the same graphs `CREATE GRAPH` makes; databases themselves are created and dropped over HTTP. The handshake reports the server as `GrafeoDB` with its version.

Configure the port with `--gwp-port` or `GRAFEO_GWP_PORT` (default: 7688).

### Bolt v5.x (BoltR)

The bolt and full builds include a Bolt v5.x wire protocol on port 7687, compatible with Neo4j drivers. The bolt image always serves it; next to HTTP it opens only with `--bolt` (`GRAFEO_BOLT=true`), which the full image sets. Use the [`boltr`](https://crates.io/crates/boltr) (0.5) Rust client or any Bolt v5 driver (Python `neo4j`, JavaScript `neo4j-driver`, etc.).

With authentication on, a driver logs in with the token as a bearer token, or with the `--auth-user` and `--auth-password` login as basic auth; a token sent as a basic password is refused.

```python
import neo4j

driver = neo4j.GraphDatabase.driver("bolt://localhost:7687", auth=neo4j.bearer_auth("my-secret-token"))
# or auth=neo4j.basic_auth("admin", "secret")
records, summary, keys = driver.execute_query("MATCH (p:Person) RETURN p.name AS name")
```

Statements run as Cypher; a client that can set RUN's extra picks another language with its `language` key. Write statements return Neo4j's `stats` in the PULL summary, which drivers expose as `summary.counters`.

Configure the port with `--bolt-port` or `GRAFEO_BOLT_PORT` (default: 7687).

With authentication on, a Bolt connection gets no database session until LOGON succeeds: nothing runs before it, also after a RESET. A write conflict with a concurrent transaction fails with the transient `Neo.TransientError.Transaction.Outdated`, which drivers retry in managed transactions. Bolt has no decimal type: an exact decimal comes back as its text (`"1.50"`).

### Health Check

```bash
curl http://localhost:7474/health
```

### API Documentation

Interactive Swagger UI is served at `http://localhost:7474/api/docs/` and the OpenAPI JSON spec at `http://localhost:7474/api/openapi.json`.

## Configuration

All settings are available as CLI flags and environment variables (prefix `GRAFEO_`). CLI flags override environment variables.

| Variable | CLI Flag | Default | Description |
|----------|----------|---------|-------------|
| `GRAFEO_HOST` | `--host` | `127.0.0.1` | Bind address for every transport; a non-loopback address needs credentials or `--allow-unauthenticated` |
| `GRAFEO_ALLOW_UNAUTHENTICATED` | `--allow-unauthenticated` | `false` | Start on a non-loopback `--host` without credentials |
| `GRAFEO_PORT` | `--port` | `7474` | HTTP bind port |
| `GRAFEO_DATA_DIR` | `--data-dir` | _(none)_ | Persistence directory (omit for in-memory) |
| `GRAFEO_READ_ONLY` | `--read-only` | `false` | Open all databases in read-only mode |
| `GRAFEO_ALLOW_EXTERNAL_ACCESS` | `--allow-external-access` | `false` | Let admin clients' statements read or write files on the server (`LOAD CSV`, `grafeo.load_nodes_csv` and the other import and export procedures), also on a read-only server or a replica (reads only; writes stay refused). Without it every client is refused (HTTP 403, GWP 42501, Bolt `Forbidden`), admins included; read-only and read-write tokens are refused either way. On a server without authentication every client is the admin, so the flag opens the server's files to every client that can connect |
| `GRAFEO_SESSION_TTL` | `--session-ttl` | `300` | Transaction session timeout (seconds) |
| `GRAFEO_QUERY_TIMEOUT` | `--query-timeout` | `30` | Query timeout in seconds over HTTP, GWP and Bolt; past it the query stops and HTTP answers 504 `timeout`. 0 disables it, the engine's own 30 s limit included |
| `GRAFEO_SHUTDOWN_TIMEOUT` | `--shutdown-timeout` | `8` | Seconds a stop (SIGTERM or Ctrl+C) waits for running requests; open transactions roll back at once. Stays under the 10 s `docker stop` gives before it kills |
| `GRAFEO_MAX_BODY_SIZE` | `--max-body-size` | `2097152` | Largest HTTP request body in bytes (2 MiB) |
| `GRAFEO_MAX_BATCH_SIZE` | `--max-batch-size` | `1000` | Most queries in one `/batch` request |
| `GRAFEO_BACKUP_DIR` | `--backup-dir` | _(none)_ | Backup directory; `/admin/{db}/backup` answers 400 without it |
| `GRAFEO_BACKUP_RETENTION` | `--backup-retention` | _(keep all)_ | Full backups to keep per database; a new backup deletes the oldest past it |
| `GRAFEO_GWP` | `--gwp` | `false` | Serve GWP next to HTTP (a build without HTTP always serves it) |
| `GRAFEO_GWP_PORT` | `--gwp-port` | `7688` | GQL Wire Protocol (gRPC) port |
| `GRAFEO_GWP_MAX_SESSIONS` | `--gwp-max-sessions` | `1000` | Max concurrent GWP sessions (0 = unlimited) |
| `GRAFEO_BOLT` | `--bolt` | `false` | Serve Bolt next to HTTP (a build without HTTP always serves it) |
| `GRAFEO_BOLT_PORT` | `--bolt-port` | `7687` | Bolt v5.x wire protocol port |
| `GRAFEO_BOLT_MAX_SESSIONS` | `--bolt-max-sessions` | `1000` | Max concurrent Bolt sessions (0 = unlimited) |
| `GRAFEO_BOLT_MAX_MESSAGE_SIZE` | `--bolt-max-message-size` | `0` | Largest Bolt message in bytes (0 = the default, 16 MiB) |
| `GRAFEO_BOLT_MAX_UNAUTHENTICATED_MESSAGE_SIZE` | `--bolt-max-unauthenticated-message-size` | `0` | Largest Bolt message before LOGON, in bytes (0 = the default, 64 KiB) |
| `GRAFEO_BOLT_HANDSHAKE_TIMEOUT` | `--bolt-handshake-timeout` | `30` | Seconds a Bolt connection has to finish its handshake, HELLO and LOGON (0 = no limit) |
| `GRAFEO_CORS_ORIGINS` | `--cors-origins` | _(none)_ | Comma-separated origins whose pages may call the API, write and open the WebSocket. `*` lets every origin read; on a server with credentials it writes only with a bearer token or API key it sends itself, and without credentials it doesn't write. The WebSocket needs a listed origin |
| `GRAFEO_TRUSTED_HOSTS` | `--trusted-hosts` | loopback + `--host` | Additional host names the server answers on (DNS-rebinding protection): a server without credentials answers only these names and IP addresses, and a Basic-auth server offers its login and takes browser writes only on them. Add every name clients use: a service name, a LAN host name, and behind a proxy the public name browsers open plus the name the proxy puts in `Host` |
| `GRAFEO_TRUSTED_PROXIES` | `--trusted-proxies` | _(none)_ | Comma-separated reverse-proxy IPs whose `X-Forwarded-For` is read, for rate limiting and the audit log's source IP; add `127.0.0.1` for a local proxy |
| `GRAFEO_LOG_LEVEL` | `--log-level` | `info` | Log level (`error`, `warn`, `info`, `debug`, `trace`) or a filter such as `info,grafeo_http=debug`. `RUST_LOG`, when set, takes its place |
| `GRAFEO_LOG_FORMAT` | `--log-format` | `pretty` | Log format: `pretty` or `json` |
| `GRAFEO_RATE_LIMIT` | `--rate-limit` | `0` | Max requests per window per IP (0 = disabled) |
| `GRAFEO_RATE_LIMIT_WINDOW` | `--rate-limit-window` | `60` | Rate limit window in seconds |
| `GRAFEO_AUDIT` | `--audit` | `false` | Audit log: JSON lines with failed authentication (source IP), refused requests, token/database lifecycle events |
| `GRAFEO_AUDIT_LOG_FILE` | `--audit-log-file` | _(stdout)_ | Audit log file, rotating at `--audit-max-size-mb` |
| `GRAFEO_AUDIT_MAX_SIZE_MB` | `--audit-max-size-mb` | `100` | Rotate the audit log file past this size in MiB (0 = never) |
| `GRAFEO_AUDIT_KEEP` | `--audit-keep` | `5` | Rotated audit log files to keep |
| `GRAFEO_AUDIT_DATA_CHANGES` | `--audit-data-changes` | `false` | Also audit write statements that changed data, SPARQL updates and graph store writes |
| `GRAFEO_REPLICATION_MODE` | `--replication-mode` | `standalone` | `standalone`, `primary` or `replica` (builds with `replication`, such as full) |
| `GRAFEO_PRIMARY_URL` | `--primary-url` | _(none)_ | A replica's primary, such as `http://primary:7474` |

### Authentication

Included in the default build and every image (feature `auth`). A server on a non-loopback `--host` refuses to start without credentials unless `--allow-unauthenticated` is given.

| Variable | CLI Flag | Default | Description |
|----------|----------|---------|-------------|
| `GRAFEO_AUTH_TOKEN` | `--auth-token` | _(none)_ | Bearer token / API key |
| `GRAFEO_AUTH_USER` | `--auth-user` | _(none)_ | HTTP Basic username (requires password) |
| `GRAFEO_AUTH_PASSWORD` | `--auth-password` | _(none)_ | HTTP Basic password (requires username) |
| `GRAFEO_PUBLIC_METRICS` | `--public-metrics` | `false` | Serve `/metrics` without credentials when auth is on |
| `GRAFEO_TOKEN_STORE_PATH` | `--token-store-path` | `{data-dir}/tokens.json` | Token store for the API tokens of `/admin/tokens`. The default applies when credentials and `--data-dir` are set; otherwise there is no store unless this flag names one |

When an auth token is set, all API endpoints require `Authorization: Bearer <token>` or `X-API-Key: <token>`. `/health`, `/ready` and the API docs (`/api/docs`, `/api/openapi.json`, whose Authorize button takes the credentials) are exempt, and `/metrics` too with `--public-metrics` (`GRAFEO_PUBLIC_METRICS`); otherwise a Prometheus scrape sends the token (`authorization` in its scrape config). On a server with a token and no user and password, the Studio's pages load without the token and the Studio asks for it, keeping it in the browser tab until the tab closes or Sign out; with a user and password, the Studio's pages need the login, which the browser asks for.

A browser page from another origin can't write (POST, PUT, PATCH, DELETE) or open the WebSocket, with or without credentials, unless `--cors-origins` lists its origin; such a request gets 403 `cross_site_request`. With `--cors-origins '*'` another origin writes only on a server with credentials, and only with a bearer token or `X-API-Key` it sets itself, never with a Basic login the browser has cached; it opens the WebSocket only when listed. Non-browser clients and Studio are unaffected by this rule.

A server without credentials answers only on loopback, `--host`, `--trusted-hosts` and IP addresses, so a DNS-rebinding page can't read it under its own name; another name, the Studio's pages included, gets 403 `untrusted_host`, and so does a request that names no host (HTTP/1.0 without `Host`); `/health` and `/ready` answer on any. This applies to every client, browsers or not: add the name clients use to `--trusted-hosts`: a service or container name, a LAN or mDNS host name, or the name a proxy puts in `Host` (the public name when it keeps `Host`, the upstream name when it rewrites it). A server with credentials answers any name, but a Basic-auth server offers the Studio's login, and takes writes from browser pages with a Basic login, only on those trusted names: under another name the browser gets no login prompt, and the 401 or the 403 `untrusted_host` says to add the name to `--trusted-hosts`. Token-only servers take a page's bearer token on any name. Wherever a page's write needs a trusted `Host` (no credentials, or a Basic login), the host in its `Origin` must be trusted too, unless `--cors-origins` lists that origin: behind a proxy that rewrites `Host` to a trusted name, list the public name the Studio is opened by as well, or its writes and WebSocket get 403 `untrusted_host`. That keeps a DNS-rebinding page served by such a proxy from writing under its own name; reads carry no `Origin`, so let the proxy serve only the names it should (`server_name`).

```bash
# Bearer token
grafeo-server --auth-token my-secret-token

# Basic auth
grafeo-server --auth-user admin --auth-password secret

# Both methods can be configured simultaneously
```

### TLS (feature: `tls`)

Requires building with `--features tls` or `--features full`.

| Variable | CLI Flag | Default | Description |
|----------|----------|---------|-------------|
| `GRAFEO_TLS_CERT` | `--tls-cert` | _(none)_ | Path to TLS certificate (PEM) |
| `GRAFEO_TLS_KEY` | `--tls-key` | _(none)_ | Path to TLS private key (PEM) |

```bash
grafeo-server --tls-cert cert.pem --tls-key key.pem
```

### Examples

```bash
# Minimal (in-memory, loopback only, no auth)
grafeo-server

# Persistent with auth and rate limiting
grafeo-server --data-dir ./data --auth-token my-token --rate-limit 100

# Production with TLS
grafeo-server --host 0.0.0.0 --data-dir /data --tls-cert /certs/cert.pem --tls-key /certs/key.pem \
  --auth-token $API_TOKEN --rate-limit 1000 --cors-origins "https://app.example.com" \
  --log-format json
```

## Feature Flags

Grafeo Server uses Cargo feature flags to control which capabilities are compiled in. The transport layers (`http`, `gwp`, `bolt`) are separate from the database functionality, so a build can leave out what a deployment doesn't use.

### Tiers

These are the builds of the Docker images. Sizes are the stripped release binary on Linux amd64, approximately.

| Tier | Cargo Command | Transport | Contents |
|------|--------------|-----------|--------------|
| **GWP** | `--no-default-features --features "gwp,auth"` | GWP (gRPC) | GQL, storage, algorithms, auth, ~15.7 MB |
| **Bolt** | `--no-default-features --features "bolt,auth"` | Bolt v5 | Cypher and GQL, storage, algorithms, auth, ~14.0 MB |
| **Standard** | _(default)_ | HTTP; GWP with `--gwp` | All languages, Studio UI, algorithms, points, auth, ~33.6 MB |
| **Full** | `--features full` | HTTP + GWP + Bolt | Everything: adds AI search, embeddings, TLS, schemas, sync and replication, ~44.9 MB |

The default features are `lpg`, `http`, `gwp`, `studio`, `all-languages`, `storage`, `algos`, `spatial`, `tracing` and `auth`.

```bash
# Standard (default)
cargo build --release

# GWP: gRPC wire protocol, GQL only
cargo build --release --no-default-features --features "gwp,auth"

# Bolt: Neo4j-compatible
cargo build --release --no-default-features --features "bolt,auth"

# Full: everything
cargo build --release --features full
```

### Build Your Own

Start with `--no-default-features` and pick what you need. Every build includes GQL, the property graph, storage and the graph algorithms, whatever the features say; add `auth` to accept credentials.

**Transport** (pick one or more):

| Feature | Description | Port |
|---------|-------------|------|
| `http` | REST API via axum (Swagger, OpenAPI, WebSocket) | 7474 |
| `gwp` | GQL Wire Protocol (gRPC); turns on `gql` and `storage` | 7688 |
| `bolt` | Bolt v5 wire protocol (Neo4j compatible); turns on `cypher` and `storage` | 7687 |

**Query languages** (pick individually or use `all-languages`):

| Feature | Description | Notes |
|---------|-------------|-------|
| `gql` | GQL (ISO/IEC 39075) | Works with all transports |
| `cypher` | Cypher (openCypher 9.0) | Works with all transports |
| `sparql` | SPARQL (W3C 1.1) | Turns on the RDF triple store |
| `gremlin` | Gremlin (Apache TinkerPop) | Works with all transports |
| `graphql` | GraphQL | Works with all transports |
| `sql-pgq` | SQL/PGQ (SQL:2023 GRAPH_TABLE) | Works with all transports |

**Engine capabilities**:

| Feature | Description | In default |
|---------|-------------|------------|
| `lpg` | Labeled property graph model | Yes |
| `storage` | `parallel` + `wal` + `grafeo-file` + `spill` + `mmap` | Yes |
| `algos` | 22+ graph algorithms via CALL procedures | Yes |
| `spatial` | Point functions: `point()`, `distance()`, `withinBBox()` | Yes |
| `tracing` | Engine tracing spans and events | Yes |
| `ai` | `vector-index` + `text-index` + `hybrid-search` + `cdc` | No |
| `embed` | In-process ONNX embedding generation | No |
| `triple-store` | RDF triple store (`rdf` is a deprecated alias) | With `sparql` |
| `ring-index` | Compact wavelet-tree triple index; turns on `triple-store` | No |
| `shacl` | SHACL validation (`/admin/{db}/validate/shacl`); turns on `sparql` | No |
| `temporal` | Append-only versioned properties | No |
| `import` | LOAD DATA format support (`jsonl-import` + `parquet-import`) | No |
| `metrics` | Engine-level Prometheus metrics | No |
| `arrow-export` | Query results as Arrow IPC for `Accept: application/vnd.apache.arrow.stream` | No |

`compact-store` and `async-storage` are deprecated, enable nothing and go in 0.7.0.

**Server extras**:

| Feature | Description | Requires |
|---------|-------------|----------|
| `studio` | Embedded web UI | Turns on `http` |
| `auth` | Bearer token + HTTP Basic auth | Any transport |
| `tls` | Built-in HTTPS/gRPCS via rustls | Any transport |
| `owl-schema` | OWL/Turtle schema loading | Turns on `sparql` |
| `rdfs-schema` | RDFS schema support | Turns on `owl-schema` |
| `json-schema` | JSON Schema validation | Nothing |
| `sync` | Change feed and `POST /db/{name}/sync`; turns on `cdc` | `http` |
| `push-changefeed` | SSE stream `/db/{name}/changes/stream`; turns on `sync` | `http` |
| `replication` | Primary and replica modes; turns on `sync` | `http` |

**Compatibility notes**:

- `gwp` uses port 7688 and `bolt` uses port 7687 by default, configurable via `--gwp-port` / `--bolt-port`; next to `http` they open only with `--gwp` / `--bolt`
- `auth` and `tls` apply to whichever transports are enabled
- All features compose freely otherwise

**Examples**:

```bash
# HTTP API without Studio UI
cargo build --release --no-default-features --features "http,all-languages,storage,auth"

# Standard + TLS
cargo build --release --features tls

# GWP + Bolt (both wire protocols, no HTTP)
cargo build --release --no-default-features --features "gwp,bolt,auth"

# Minimal AI server (HTTP + GQL + vector/text search)
cargo build --release --no-default-features --features "http,gql,storage,ai,auth"
```

### Docker Build Targets

The Dockerfile supports four build targets matching the tiers:

```bash
docker build --target gwp      -t grafeo-server:gwp .       # GWP-only, port 7688
docker build --target bolt     -t grafeo-server:bolt .       # Bolt-only, port 7687
docker build --target standard -t grafeo-server:standard .   # HTTP + UI, port 7474 (default)
docker build --target full     -t grafeo-server:full .       # All ports
```

### Feature Discovery

The `/health` endpoint reports which features are compiled into the running server (here the default build):

```json
{
  "status": "ok",
  "version": "0.6.5",
  "features": {
    "languages": ["gql", "cypher", "sparql", "gremlin", "graphql", "sql-pgq"],
    "engine": ["parallel", "wal", "spill", "mmap", "grafeo-file", "spatial"],
    "server": ["auth", "gwp"]
  },
  "auth": {"credentials": true, "token_store": true}
}
```

## Upgrading to 0.6.5

grafeo 0.6.5 checks queries more strictly, so a query that ran on 0.6.4 can fail or return other rows: among others, a misspelled name in a subquery, a null in a `MERGE` pattern and a `CAST` of text that is no date are errors now. Go through the 0.6.5 sections of [Upgrading to 0.6](https://docs.grafeo.dev/get-started/upgrading/0.6/) with the queries your clients send before you upgrade.

## Upgrading to 0.6.4

A database that 0.6.4 has written opens in 0.6.4 or later only. At its first checkpoint under 0.6.4 the engine keeps the 0.6.3 file beside it as `data.grafeo.pre-0.6.4`, with its WAL as `data.grafeo.pre-0.6.4.wal`; that copy is the one 0.6.3 opens, without the changes made since. `POST /db` refuses a name whose directory still holds such a copy.

## Upgrading to 0.6

A 0.6 server migrates a 0.5.x data directory on its first read-write start and 0.5.x can't open the result, so back up first; the steps, the way back and the changed query results are in [Upgrading to 0.6](https://docs.grafeo.dev/get-started/upgrading/0.6/).

## Development

```bash
mkdir -p client/dist         # The Rust build needs it: build the web UI, or leave it empty
cargo build                  # Debug build
cargo test                   # Run tests (default features)
cargo fmt --all -- --check   # Check formatting
cargo clippy --all-targets -- -D warnings  # Lint
cargo clippy --workspace --all-targets --all-features -- -D warnings  # Lint every feature
cargo deny check             # License/advisory audit
```

### Web UI development

```bash
# Terminal 1: Server
cargo run

# Terminal 2: UI dev server with HMR (proxies API to :7474)
cd client && npm run dev
# Open http://localhost:5173
```

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for development setup, code style and pull request guidelines.

## Related

- [Grafeo](https://github.com/GrafeoDB/grafeo), the embeddable graph database engine
- [grafeo-web](https://github.com/GrafeoDB/grafeo-web), Grafeo in the browser via WebAssembly
- [anywidget-graph](https://github.com/GrafeoDB/anywidget-graph), interactive graph visualization for notebooks

## License

Apache-2.0. The Docker images include the server and Rust dependency licence texts under `/usr/share/doc/grafeo-server/`; the Studio serves the production package notices at `/studio/licenses/THIRD-PARTY.txt`.
