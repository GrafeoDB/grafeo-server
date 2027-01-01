//! Multi-database registry.
//!
//! Each named database is an independent `GrafeoDB` instance. The `"default"`
//! database always exists and cannot be deleted.
//!
//! Session management has been moved to `SessionRegistry`: this module only
//! handles database lifecycle (create/delete/list/info).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use arc_swap::ArcSwap;
use dashmap::{DashMap, DashSet};
use grafeo_engine::{Config, ConfigError, DurabilityMode, GrafeoDB};

use serde::{Deserialize, Serialize};

use crate::error::ServiceError;
use crate::types::{CreateDatabaseRequest, DatabaseOptions, DatabaseType, StorageMode};

/// Default memory limit for new databases: 512 MB.
const DEFAULT_MEMORY_LIMIT: usize = 512 * 1024 * 1024;

/// File in a persistent database's directory that records the options it
/// was created with, so every reopen applies them again (grafeo-server#67).
///
/// Engine 0.6 stores most creation settings in the database file itself
/// (grafeo#551), but not the server's database type (`owl-schema`,
/// `rdfs-schema` and `json-schema` are server types over the engine's two
/// graph models) nor the thread count, which only the server reports, so the
/// server keeps writing this file. The settings both hold are the same values.
pub const OPTIONS_FILE: &str = "options.json";

/// What [`OPTIONS_FILE`] holds: the database type and its creation options
/// with defaults filled in.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredOptions {
    database_type: DatabaseType,
    options: DatabaseOptions,
}

/// Fills in the defaults `create` applies, so the stored options reproduce
/// the database exactly.
fn resolve_options(options: &DatabaseOptions) -> DatabaseOptions {
    DatabaseOptions {
        memory_limit_bytes: Some(options.memory_limit_bytes.unwrap_or(DEFAULT_MEMORY_LIMIT)),
        backward_edges: Some(options.backward_edges.unwrap_or(true)),
        threads: Some(
            options
                .threads
                .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get())),
        ),
        ..options.clone()
    }
}

/// Applies a database's type and options to an engine config. `create` and
/// every reopen share it, so a reopened database gets the settings it was
/// created with.
fn configure(
    config: Config,
    database_type: DatabaseType,
    options: &DatabaseOptions,
) -> Result<Config, ServiceError> {
    // The engine has no use for the thread count, so only the server checks it.
    if options.threads == Some(0) {
        return Err(ServiceError::BadRequest(
            "threads must be greater than zero".to_string(),
        ));
    }
    let mut config = config.with_graph_model(database_type.graph_model());
    if let Some(limit) = options.memory_limit_bytes {
        config = config.with_memory_limit(limit);
    }
    if options.backward_edges == Some(false) {
        config = config.without_backward_edges();
    }
    if options.wal_enabled == Some(false) {
        config = config.without_wal();
    }
    if let Some(ref durability) = options.wal_durability {
        config = config.with_wal_durability(parse_durability(durability)?);
    }
    if let Some(ref spill_path) = options.spill_path {
        config = config.with_spill_path(spill_path);
    }
    if let Some(ref section_tiers) = options.section_tiers {
        for (section_name, tier_str) in section_tiers {
            config = config.with_section_tier(
                parse_section_type(section_name)?,
                parse_tier_override(tier_str)?,
            );
        }
    }
    Ok(config)
}

/// The metadata a database with these resolved options reports.
fn metadata_for(
    database_type: DatabaseType,
    storage_mode: StorageMode,
    options: &DatabaseOptions,
) -> DatabaseMetadata {
    DatabaseMetadata {
        database_type: database_type.as_str().to_string(),
        storage_mode: storage_mode.as_str().to_string(),
        backward_edges: options.backward_edges.unwrap_or(true),
        threads: options.threads.unwrap_or(1),
    }
}

/// Why [`OPTIONS_FILE`] could not be read as [`StoredOptions`].
struct StoredOptionsError {
    message: String,
    /// The stored graph model, when the file is JSON with a readable
    /// `database_type` but values of the wrong type (`"threads": "8"`).
    database_type: Option<DatabaseType>,
}

/// Reads a database's [`OPTIONS_FILE`]; `Ok(None)` when it has none.
fn read_stored_options(db_dir: &Path) -> Result<Option<StoredOptions>, StoredOptionsError> {
    let text = match std::fs::read_to_string(db_dir.join(OPTIONS_FILE)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(StoredOptionsError {
                message: e.to_string(),
                database_type: None,
            });
        }
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e: serde_json::Error| StoredOptionsError {
            message: e.to_string(),
            database_type: serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|value| value.get("database_type").cloned())
                .and_then(|value| serde_json::from_value(value).ok()),
        })
}

/// Writes a database's [`OPTIONS_FILE`] through a temp file and a rename,
/// so a crash never leaves half a file.
fn write_stored_options(db_dir: &Path, stored: &StoredOptions) -> Result<(), ServiceError> {
    let json = serde_json::to_string_pretty(stored)
        .map_err(|e| ServiceError::Internal(format!("failed to encode database options: {e}")))?;
    let tmp = db_dir.join(format!("{OPTIONS_FILE}.tmp"));
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::rename(&tmp, db_dir.join(OPTIONS_FILE)))
        .map_err(|e| ServiceError::Internal(format!("failed to write options.json: {e}")))
}

/// Releases a name reserved by [`DatabaseManager::reserve_name`] on drop, so
/// early returns and `?` cannot leak a reservation.
struct CreateReservation<'a> {
    creating: &'a DashSet<String>,
    name: &'a str,
}

impl Drop for CreateReservation<'_> {
    fn drop(&mut self) {
        self.creating.remove(self.name);
    }
}

/// Undoes a failed [`DatabaseManager::create`] after the directory step.
/// When the call created the directory it is removed whole; otherwise only
/// the files this call produces are removed, so anything else in a
/// pre-existing directory survives.
fn rollback_create(dir: &Path, created_dir: bool) {
    if created_dir {
        let _ = std::fs::remove_dir_all(dir);
        return;
    }
    let options_tmp = format!("{OPTIONS_FILE}.tmp");
    for file in [
        OPTIONS_FILE,
        options_tmp.as_str(),
        "data.grafeo",
        "data.grafeo.wal",
    ] {
        let path = dir.join(file);
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The entries in `dir` that belong to a database and that a create must
/// never adopt or overwrite: `data.grafeo` and its WAL, the legacy
/// `grafeo.db` and its WAL that startup migrates, the pre-restore copy
/// of an interrupted epoch restore with its WAL, and the 0.5.x files engine
/// 0.6 keeps when it migrates a database (`data.grafeo.pre-0.6` and its WAL)
/// and the 0.6.3 file engine 0.6.4 keeps at its first checkpoint
/// (`data.grafeo.pre-0.6.4` and its WAL), each of which may be the only copy
/// of that database an older server opens. An entry of any kind counts,
/// a dangling symbolic link included (the engine would create the file it
/// points to), and so does an entry that cannot be checked for any reason
/// but its absence.
fn database_files_present(dir: &Path) -> Vec<PathBuf> {
    [
        "data.grafeo",
        "data.grafeo.wal",
        "grafeo.db",
        "grafeo.db.wal",
        "data.grafeo.pre-restore",
        "data.grafeo.pre-restore.wal",
        "data.grafeo.pre-0.6",
        "data.grafeo.pre-0.6.wal",
        "data.grafeo.pre-0.6.4",
        "data.grafeo.pre-0.6.4.wal",
    ]
    .iter()
    .map(|file| dir.join(file))
    .filter(|path| crate::backup::path_present(path))
    .collect()
}

/// Whether `dir` holds any [`database_files_present`].
fn has_database_files(dir: &Path) -> bool {
    !database_files_present(dir).is_empty()
}

/// Name validation: starts with letter, then alphanumeric/underscore/hyphen, max 64 chars.
fn is_valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_alphabetic() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Parses a WAL durability string into an engine `DurabilityMode`.
fn parse_durability(s: &str) -> Result<DurabilityMode, ServiceError> {
    match s.to_lowercase().as_str() {
        "sync" => Ok(DurabilityMode::Sync),
        "batch" => Ok(DurabilityMode::default()), // Batch with default params
        "adaptive" => Ok(DurabilityMode::adaptive(std::time::Duration::from_millis(
            100,
        ))),
        "nosync" => Ok(DurabilityMode::NoSync),
        other => Err(ServiceError::BadRequest(format!(
            "invalid wal_durability '{other}': expected \"sync\", \"batch\", \"adaptive\", or \"nosync\""
        ))),
    }
}

fn parse_section_type(name: &str) -> Result<grafeo_common::storage::SectionType, ServiceError> {
    use grafeo_common::storage::SectionType;
    Ok(match name {
        "LpgStore" => SectionType::LpgStore,
        "RdfStore" => SectionType::RdfStore,
        "CompactStore" => SectionType::CompactStore,
        "VectorStore" => SectionType::VectorStore,
        "TextIndex" => SectionType::TextIndex,
        "RdfRing" => SectionType::RdfRing,
        "PropertyIndex" => SectionType::PropertyIndex,
        "Catalog" => SectionType::Catalog,
        other => {
            return Err(ServiceError::BadRequest(format!(
                "unknown section type '{other}': expected one of \
                 LpgStore, RdfStore, CompactStore, VectorStore, TextIndex, \
                 RdfRing, PropertyIndex, Catalog"
            )));
        }
    })
}

fn parse_tier_override(s: &str) -> Result<grafeo_common::storage::TierOverride, ServiceError> {
    use grafeo_common::storage::TierOverride;
    match s.to_lowercase().as_str() {
        "auto" => Ok(TierOverride::Auto),
        "force_ram" | "forceram" => Ok(TierOverride::ForceRam),
        "force_disk" | "forcedisk" => Ok(TierOverride::ForceDisk),
        other => Err(ServiceError::BadRequest(format!(
            "invalid tier '{other}': expected \"auto\", \"force_ram\", or \"force_disk\""
        ))),
    }
}

/// Whether the engine can spill a section of this type to disk in this build.
/// Engine 0.6.2 allows `force_disk` only on the vector store, and only in a
/// build with `wal` and `vector-index` (whose consumer writes the spill
/// files); anything else is refused at open with
/// `ForceDiskOnUnspillableSection`.
fn section_can_spill(section: grafeo_common::storage::SectionType) -> bool {
    matches!(section, grafeo_common::storage::SectionType::VectorStore)
        && cfg!(feature = "wal")
        && cfg!(feature = "vector-index")
}

/// Rejects `force_disk` for sections the engine cannot spill in this build
/// (see [`section_can_spill`]), before the engine opens the database and
/// fails with `ForceDiskOnUnspillableSection`. Called from `create` only; the
/// reopen path sanitizes stored tiers instead (see [`sanitize_stored_tiers`]).
fn validate_spillable_sections(options: &DatabaseOptions) -> Result<(), ServiceError> {
    let Some(ref section_tiers) = options.section_tiers else {
        return Ok(());
    };
    for (section_name, tier_str) in section_tiers {
        let section = parse_section_type(section_name)?;
        if matches!(
            parse_tier_override(tier_str)?,
            grafeo_common::storage::TierOverride::ForceDisk
        ) && !section_can_spill(section)
        {
            return Err(ServiceError::BadRequest(format!(
                "section '{section_name}' cannot be kept on disk: only the vector store \
                 spills, and only in a server built with the 'wal' and 'vector-index' features"
            )));
        }
    }
    Ok(())
}

/// Maps stored `force_disk` tiers the engine cannot spill in this build back
/// to `auto`, so a database created on an older server (or a build with
/// different features) still opens after the upgrade; the data is kept and
/// only the tier override is dropped. Called on the reopen path only.
fn sanitize_stored_tiers(options: &mut DatabaseOptions, options_path: &Path) {
    let Some(tiers) = options.section_tiers.as_mut() else {
        return;
    };
    for (name, tier) in tiers.iter_mut() {
        if tier == "force_disk"
            && let Ok(section) = parse_section_type(name)
            && !section_can_spill(section)
        {
            tracing::warn!(
                path = %options_path.display(),
                section = %name,
                "dropping stored force_disk tier: this build cannot spill that section (engine 0.6.2 spills only the vector store, with 'wal' and 'vector-index')"
            );
            *tier = "auto".to_string();
        }
    }
}

/// Creation-time metadata stored alongside each database.
#[derive(Clone)]
pub struct DatabaseMetadata {
    pub database_type: String,
    pub storage_mode: String,
    pub backward_edges: bool,
    pub threads: usize,
}

impl Default for DatabaseMetadata {
    fn default() -> Self {
        let num_cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self {
            database_type: "lpg".to_string(),
            storage_mode: "in-memory".to_string(),
            backward_edges: true,
            threads: num_cpus,
        }
    }
}

/// Database availability state.
const STATE_AVAILABLE: u8 = 0;
const STATE_RESTORING: u8 = 1;

/// A single database instance with its metadata.
///
/// The `GrafeoDB` handle is behind an `ArcSwap` so that restore can hot-swap
/// the handle without removing the entry from the registry. Callers use
/// `entry.db()` to get a snapshot of the current handle.
pub struct DatabaseEntry {
    inner: ArcSwap<GrafeoDB>,
    state: AtomicU8,
    pub metadata: DatabaseMetadata,
    /// Whose turn it is to write a document into the graph store. Two writes that find a graph
    /// empty don't conflict, so at once they would leave both documents in it.
    pub(crate) graph_writes: parking_lot::Mutex<()>,
}

impl std::fmt::Debug for DatabaseEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseEntry")
            .field("inner", &"ArcSwap<GrafeoDB>")
            .field("state", &self.state.load(Ordering::Relaxed))
            .field("metadata", &self.metadata.database_type)
            .finish_non_exhaustive()
    }
}

impl DatabaseEntry {
    /// Creates a new entry in the `Available` state.
    pub fn new(db: Arc<GrafeoDB>, metadata: DatabaseMetadata) -> Self {
        Self {
            inner: ArcSwap::from(db),
            state: AtomicU8::new(STATE_AVAILABLE),
            metadata,
            graph_writes: parking_lot::Mutex::new(()),
        }
    }

    /// Returns a snapshot of the current database handle.
    ///
    /// Lock-free on the read path. The returned `Arc` keeps the handle alive
    /// even if a concurrent restore swaps in a new one.
    pub fn db(&self) -> Arc<GrafeoDB> {
        self.inner.load_full()
    }

    /// Atomically swaps the database handle. Used by restore.
    pub fn swap_db(&self, new_db: Arc<GrafeoDB>) {
        self.inner.store(new_db);
    }

    /// Returns `true` if the database is currently being restored.
    pub fn is_restoring(&self) -> bool {
        self.state.load(Ordering::Acquire) == STATE_RESTORING
    }

    /// Marks the database as restoring. Returns `false` if already restoring.
    pub fn set_restoring(&self) -> bool {
        self.state
            .compare_exchange(
                STATE_AVAILABLE,
                STATE_RESTORING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// Marks the database as available again.
    pub fn set_available(&self) {
        self.state.store(STATE_AVAILABLE, Ordering::Release);
    }

    /// Consumes the entry and returns the inner `Arc<GrafeoDB>` and metadata.
    ///
    /// Used by compact, which takes the database out with `Arc::try_unwrap`
    /// for `&mut GrafeoDB` access. The entry must not be in the DashMap when
    /// calling this.
    pub fn into_parts(self) -> (Arc<GrafeoDB>, DatabaseMetadata) {
        (self.inner.into_inner(), self.metadata)
    }
}

/// Thread-safe registry of named database instances.
pub struct DatabaseManager {
    databases: DashMap<String, Arc<DatabaseEntry>>,
    /// Names with a `create` in flight, so two creates of one name cannot both
    /// pass the on-disk check and then roll back each other's files.
    creating: DashSet<String>,
    /// If `Some`, databases are persisted under `{data_dir}/{name}/data.grafeo`.
    data_dir: Option<PathBuf>,
    /// When `true`, reject all write operations.
    read_only: bool,
    /// When `true`, enable CDC on every database (needed for replication).
    #[cfg(feature = "cdc")]
    cdc_enabled: bool,
}

impl DatabaseManager {
    /// Creates a new manager. In persistent mode, scans `data_dir` for existing
    /// database subdirectories and opens each one. Ensures the `"default"` database
    /// always exists. Performs migration from the old single-file layout if needed.
    ///
    /// # Panics
    ///
    /// Where [`try_new`](Self::try_new) returns an error, and on the start-up
    /// failures `try_new` still panics on.
    pub fn new(data_dir: Option<&str>, read_only: bool) -> Self {
        Self::try_new(data_dir, read_only).unwrap_or_else(|e| panic!("{e}"))
    }

    /// As [`new`](Self::new), but a read-only manager whose data directory has
    /// no default database returns an error instead of panicking (a
    /// read-only start creates no database).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Unavailable`] for a read-only data directory without a
    /// default database.
    pub fn try_new(data_dir: Option<&str>, read_only: bool) -> Result<Self, ServiceError> {
        Self::empty(data_dir, read_only).open_all()
    }

    /// As [`try_new`](Self::try_new), for a replication primary: every
    /// database it opens or creates captures changes for replicas
    /// (`Config::with_cdc`) for as long as it is open; nothing is stored, so
    /// a server started again as a non-primary captures nothing.
    ///
    /// # Errors
    ///
    /// As [`try_new`](Self::try_new).
    #[cfg(feature = "cdc")]
    pub fn try_new_with_cdc(data_dir: Option<&str>, read_only: bool) -> Result<Self, ServiceError> {
        Self {
            cdc_enabled: true,
            ..Self::empty(data_dir, read_only)
        }
        .open_all()
    }

    /// A manager that holds no database yet.
    fn empty(data_dir: Option<&str>, read_only: bool) -> Self {
        Self {
            databases: DashMap::new(),
            creating: DashSet::new(),
            data_dir: data_dir.map(PathBuf::from),
            read_only,
            #[cfg(feature = "cdc")]
            cdc_enabled: false,
        }
    }

    /// `config` with change capture on when this manager is a replication
    /// primary's.
    fn capture(&self, config: Config) -> Config {
        #[cfg(feature = "cdc")]
        if self.cdc_enabled {
            return config.with_cdc();
        }
        config
    }

    /// Opens the databases of the data directory, and the default database.
    fn open_all(self) -> Result<Self, ServiceError> {
        let mgr = self;
        if let Some(ref dir) = mgr.data_dir {
            std::fs::create_dir_all(dir).map_err(|e| {
                ServiceError::Unavailable(format!(
                    "cannot create the data directory {}: {e}",
                    dir.display()
                ))
            })?;

            // Migration: old flat layout had `{data_dir}/grafeo.db` directly.
            // Skip in read-only mode: can't rename on read-only mounts.
            let old_flat = dir.join("grafeo.db");
            if !mgr.read_only && old_flat.exists() {
                let new_dir = dir.join("default");
                std::fs::create_dir_all(&new_dir).map_err(|e| {
                    ServiceError::Unavailable(format!("cannot create {}: {e}", new_dir.display()))
                })?;
                let new_path = new_dir.join("data.grafeo");
                if !new_path.exists() {
                    tracing::info!("Migrating old flat layout to default/data.grafeo");
                    std::fs::rename(&old_flat, &new_path).map_err(|e| {
                        ServiceError::Unavailable(format!(
                            "cannot move {} to {}: {e}",
                            old_flat.display(),
                            new_path.display()
                        ))
                    })?;
                    let old_wal = dir.join("grafeo.db.wal");
                    if old_wal.exists() {
                        let new_wal = new_dir.join("data.grafeo.wal");
                        let _ = std::fs::rename(&old_wal, &new_wal);
                    }
                }
            }

            // Read-only flat layout: open {data_dir}/grafeo.db directly as "default"
            if mgr.read_only && old_flat.exists() && !mgr.databases.contains_key("default") {
                tracing::info!("Opening legacy flat layout in read-only mode");
                match GrafeoDB::open_read_only(old_flat.to_str().unwrap()) {
                    Ok(db) => {
                        mgr.databases.insert(
                            "default".to_string(),
                            Arc::new(DatabaseEntry::new(
                                Arc::new(db),
                                DatabaseMetadata {
                                    storage_mode: "persistent".to_string(),
                                    ..Default::default()
                                },
                            )),
                        );
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "Failed to open legacy flat layout");
                    }
                }
            }

            // Scan subdirectories for existing databases
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        // A crash between the two renames of an epoch restore
                        // leaves the original at the pre-restore path.
                        crate::backup::recover_orphaned_pre_restore(&path, mgr.read_only);

                        // Migrate legacy grafeo.db → data.grafeo (skip in read-only mode)
                        let legacy = path.join("grafeo.db");
                        let current = path.join("data.grafeo");
                        if !mgr.read_only && legacy.exists() && !current.exists() {
                            tracing::info!(path = %path.display(), "Migrating grafeo.db to data.grafeo");
                            let _ = std::fs::rename(&legacy, &current);
                            let legacy_wal = path.join("grafeo.db.wal");
                            if legacy_wal.exists() {
                                let _ = std::fs::rename(&legacy_wal, path.join("data.grafeo.wal"));
                            }
                        }

                        // Try data.grafeo first, fall back to legacy grafeo.db
                        let db_file = if current.exists() {
                            current
                        } else if legacy.exists() {
                            legacy
                        } else {
                            continue;
                        };
                        {
                            let name = entry.file_name().to_string_lossy().to_string();
                            tracing::info!(name = %name, read_only = mgr.read_only, "Opening database");
                            let (config, stored_metadata) = match mgr.reopen_config(&db_file) {
                                Ok(pair) => pair,
                                Err(e) => {
                                    tracing::error!(name = %name, error = %e, "Not opening database, skipping");
                                    continue;
                                }
                            };
                            match GrafeoDB::with_config(config) {
                                Ok(db) => {
                                    let metadata =
                                        stored_metadata.unwrap_or_else(|| DatabaseMetadata {
                                            database_type: db
                                                .graph_model()
                                                .to_string()
                                                .to_lowercase(),
                                            storage_mode: "persistent".to_string(),
                                            backward_edges: true,
                                            threads: std::thread::available_parallelism()
                                                .map_or(1, |n| n.get()),
                                        });
                                    mgr.databases.insert(
                                        name,
                                        Arc::new(DatabaseEntry::new(Arc::new(db), metadata)),
                                    );
                                }
                                Err(e) => {
                                    tracing::error!(name = %name, error = %e, "Failed to open database, skipping");
                                }
                            }
                        }
                    }
                }
            }

            // Ensure "default" exists
            if !mgr.databases.contains_key("default") {
                let default_dir = dir.join("default");
                if mgr.read_only {
                    return Err(ServiceError::Unavailable(format!(
                        "read-only mode needs an existing default database, and {} has none \
                         (or it did not open: see the log above). Start once without \
                         --read-only to create it, or point --data-dir at a directory that \
                         holds one",
                        dir.display()
                    )));
                }
                // An empty default must never be created next to files of an
                // earlier one: it would shadow them, or adopt and rewrite
                // them. Recovery is retried on every start.
                let leftovers: Vec<String> = database_files_present(&default_dir)
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect();
                if !leftovers.is_empty() {
                    return Err(ServiceError::Unavailable(format!(
                        "refusing to create an empty default database: found {} from an earlier one that did not open. Check the server log for the reason (an interrupted epoch restore, options.json, a lock, a file written by a newer version), fix or move these files, then start again",
                        leftovers.join(", ")
                    )));
                }
                std::fs::create_dir_all(&default_dir).map_err(|e| {
                    ServiceError::Unavailable(format!(
                        "cannot create {}: {e}",
                        default_dir.display()
                    ))
                })?;
                let db_path = default_dir.join("data.grafeo");
                tracing::info!("Creating default persistent database");
                let db = GrafeoDB::with_config(mgr.capture(Config::persistent(&db_path))).map_err(
                    |e| {
                        ServiceError::Unavailable(format!(
                            "cannot create the default database {}: {e}",
                            db_path.display()
                        ))
                    },
                )?;
                mgr.databases.insert(
                    "default".to_string(),
                    Arc::new(DatabaseEntry::new(
                        Arc::new(db),
                        DatabaseMetadata {
                            storage_mode: "persistent".to_string(),
                            ..Default::default()
                        },
                    )),
                );
            }
        } else {
            // In-memory mode: create a single default database
            tracing::info!("Creating default in-memory database");
            mgr.databases.insert(
                "default".to_string(),
                Arc::new(DatabaseEntry::new(
                    Arc::new(
                        GrafeoDB::with_config(mgr.capture(Config::in_memory())).map_err(|e| {
                            ServiceError::Unavailable(format!(
                                "cannot create the default database: {e}"
                            ))
                        })?,
                    ),
                    DatabaseMetadata::default(),
                )),
            );
        }

        Ok(mgr)
    }

    /// Returns a clone of the `Arc<DatabaseEntry>` for the given database name.
    pub fn get(&self, name: &str) -> Option<Arc<DatabaseEntry>> {
        self.databases.get(name).map(|e| Arc::clone(e.value()))
    }

    /// Returns a database entry, rejecting if it's currently being restored.
    ///
    /// Use this in request paths where a 503 is appropriate during restore.
    pub fn get_available(&self, name: &str) -> Result<Arc<DatabaseEntry>, ServiceError> {
        let entry = self
            .get(name)
            .ok_or_else(|| ServiceError::NotFound(format!("database '{name}' not found")))?;

        if entry.is_restoring() {
            return Err(ServiceError::Unavailable(format!(
                "database '{name}' is currently being restored"
            )));
        }

        Ok(entry)
    }

    /// Engine config for reopening the persistent database at `db_file`.
    ///
    /// Applies the options in the database's [`OPTIONS_FILE`] and returns the
    /// metadata they imply. A database without the file (created before
    /// 0.5.44, or the `default` database) opens with engine defaults and
    /// `None` metadata, as before. A file with a value the engine refuses
    /// (zero memory), zero threads, an unknown name or a value of the wrong
    /// type falls back to engine defaults with the stored graph model. A file
    /// that is not JSON, or has no readable `database_type`, is logged and
    /// ignored; its graph model is unknown, so it opens as before.
    ///
    /// # Errors
    ///
    /// Returns an error, and the database must stay closed, when the stored
    /// graph model fails the engine's validation, for example an RDF database
    /// on a build without the triple store: opening it with another model
    /// would rewrite the file without its data.
    pub fn reopen_config(
        &self,
        db_file: &Path,
    ) -> Result<(Config, Option<DatabaseMetadata>), ServiceError> {
        let (config, metadata) = self.stored_config(db_file)?;
        // A reopened database keeps change capture on a replication primary,
        // as `create` does for a new one.
        Ok((self.capture(config), metadata))
    }

    /// [`Self::reopen_config`] without the server-wide settings.
    fn stored_config(
        &self,
        db_file: &Path,
    ) -> Result<(Config, Option<DatabaseMetadata>), ServiceError> {
        let base = if self.read_only {
            Config::read_only(db_file)
        } else {
            Config::persistent(db_file)
        };
        let Some(db_dir) = db_file.parent() else {
            return Ok((base, None));
        };
        let options_path = db_dir.join(OPTIONS_FILE);
        let stored = match read_stored_options(db_dir) {
            Ok(Some(stored)) => stored,
            Ok(None) => return Ok((base, None)),
            Err(e) => {
                // With a readable model the file's values are ignored and the
                // model is kept. A file that is not JSON, or has no readable
                // `database_type`, has an unknown model and opens as before.
                return match e.database_type {
                    Some(database_type) => {
                        Self::type_only_config(base, database_type, &options_path, &e.message)
                    }
                    None => {
                        tracing::warn!(
                            path = %options_path.display(),
                            error = %e.message,
                            "Ignoring unreadable options.json; opening with engine defaults"
                        );
                        Ok((base, None))
                    }
                };
            }
        };
        // `configure` checks names and the thread count; the engine checks the
        // other values. A file with a value-range error or an unknown name falls back to the base
        // config with the stored graph model. The model is kept because the
        // file's sections depend on it: opening an RDF file as a property
        // graph would rewrite it without its RDF data at the next checkpoint.
        // Any other validation error keeps the database closed.
        let mut stored = stored;
        sanitize_stored_tiers(&mut stored.options, &options_path);
        let configured = match configure(base.clone(), stored.database_type, &stored.options) {
            Ok(config) => config,
            Err(e) => {
                return Self::type_only_config(
                    base,
                    stored.database_type,
                    &options_path,
                    &e.to_string(),
                );
            }
        };
        match configured.validate() {
            Ok(()) => {
                let metadata = metadata_for(
                    stored.database_type,
                    StorageMode::Persistent,
                    &stored.options,
                );
                Ok((configured, Some(metadata)))
            }
            Err(e @ (ConfigError::ZeroMemoryLimit | ConfigError::ZeroAdaptiveFlushInterval)) => {
                Self::type_only_config(base, stored.database_type, &options_path, &e.to_string())
            }
            Err(e) => Err(Self::keep_closed(&options_path, &e)),
        }
    }

    /// The base config with the stored database type's graph model, for a
    /// file whose options are ignored because of `reason`. That config must pass
    /// validation, or the database stays closed.
    fn type_only_config(
        base: Config,
        database_type: DatabaseType,
        options_path: &Path,
        reason: &str,
    ) -> Result<(Config, Option<DatabaseMetadata>), ServiceError> {
        let config = base.with_graph_model(database_type.graph_model());
        match config.validate() {
            Ok(()) => {
                tracing::warn!(
                    path = %options_path.display(),
                    error = %reason,
                    "Ignoring invalid options.json; falling back to engine defaults with the stored database type"
                );
                Ok((config, None))
            }
            // A value error cannot come from a base config; treat it like any
            // other error and keep the database closed.
            Err(e) => Err(Self::keep_closed(options_path, &e)),
        }
    }

    /// The error for a stored config the engine rejects in a way that must
    /// not be worked around.
    fn keep_closed(options_path: &Path, error: &ConfigError) -> ServiceError {
        match error {
            ConfigError::RdfFeatureRequired => ServiceError::Internal(format!(
                "{} declares an RDF-based database, but this server was built without the triple store; use a server built with it. The database stays closed and its files are untouched",
                options_path.display()
            )),
            other => ServiceError::Internal(format!(
                "{} fails the engine's validation ({other}); the database stays closed and its files are untouched",
                options_path.display()
            )),
        }
    }

    /// Reserves `name` for a `create` in flight; the guard releases it on drop.
    fn reserve_name<'a>(&'a self, name: &'a str) -> Result<CreateReservation<'a>, ServiceError> {
        if self.creating.insert(name.to_string()) {
            Ok(CreateReservation {
                creating: &self.creating,
                name,
            })
        } else {
            Err(ServiceError::Conflict(format!(
                "database '{name}' is being created"
            )))
        }
    }

    /// Creates a new named database from a full request.
    pub fn create(&self, req: &CreateDatabaseRequest) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::ReadOnly);
        }

        let name = &req.name;

        if !is_valid_name(name) {
            return Err(ServiceError::BadRequest(format!(
                "invalid database name '{name}': must start with a letter, contain only \
                 alphanumeric/underscore/hyphen, and be at most 64 characters"
            )));
        }

        if self.databases.contains_key(name.as_str()) {
            return Err(ServiceError::Conflict(format!(
                "database '{name}' already exists"
            )));
        }

        let _reservation = self.reserve_name(name)?;
        // Re-check: another create may have finished between the two checks.
        if self.databases.contains_key(name.as_str()) {
            return Err(ServiceError::Conflict(format!(
                "database '{name}' already exists"
            )));
        }

        // Validate: schema types require their feature flag
        #[cfg(not(feature = "owl-schema"))]
        if req.database_type == DatabaseType::OwlSchema {
            return Err(ServiceError::BadRequest(
                "OWL Schema databases require the server to be compiled with the 'owl-schema' feature".to_string(),
            ));
        }
        #[cfg(not(feature = "rdfs-schema"))]
        if req.database_type == DatabaseType::RdfsSchema {
            return Err(ServiceError::BadRequest(
                "RDFS Schema databases require the server to be compiled with the 'rdfs-schema' feature".to_string(),
            ));
        }
        #[cfg(not(feature = "json-schema"))]
        if req.database_type == DatabaseType::JsonSchema {
            return Err(ServiceError::BadRequest(
                "JSON Schema databases require the server to be compiled with the 'json-schema' feature".to_string(),
            ));
        }

        // Validate: schema types require a schema file
        if req.database_type.requires_schema_file() && req.schema_file.is_none() {
            return Err(ServiceError::BadRequest(format!(
                "database type '{}' requires a schema_file",
                req.database_type
            )));
        }

        // Build the engine config. Invalid options are rejected before any
        // directory is created.
        let resolved = resolve_options(&req.options);
        let db_dir = match req.storage_mode {
            StorageMode::InMemory => None,
            StorageMode::Persistent => {
                let dir = self.data_dir.as_ref().ok_or_else(|| {
                    ServiceError::BadRequest(
                        "persistent storage requires the server to be started with --data-dir"
                            .to_string(),
                    )
                })?;
                Some(dir.join(name.as_str()))
            }
        };
        // A replication primary's new database captures changes from its first commit.
        let base = self.capture(match &db_dir {
            Some(dir) => Config::persistent(dir.join("data.grafeo")),
            None => Config::in_memory(),
        });
        validate_spillable_sections(&resolved)?;
        let config = configure(base, req.database_type, &resolved)?;
        if req.options.threads.is_some() {
            tracing::warn!(
                database = %name,
                "The `threads` option is deprecated and has no effect; it is removed in 0.7.0"
            );
        }

        // Never adopt or overwrite a database that is on disk but absent from
        // the map (skipped at startup because it is corrupt or its options
        // fail validation). A leftover options.json alone is the remains of
        // an interrupted create (options.json is written before data.grafeo),
        // so create may replace it and a rollback may remove it.
        if let Some(ref dir) = db_dir
            && has_database_files(dir)
        {
            return Err(ServiceError::Conflict(format!(
                "database '{name}' already exists on disk"
            )));
        }

        // Decode the schema before any filesystem change.
        let schema_bytes = match req.schema_file {
            Some(ref schema_b64) => Some(
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, schema_b64)
                    .map_err(|e| {
                        ServiceError::BadRequest(format!("invalid base64 in schema_file: {e}"))
                    })?,
            ),
            None => None,
        };

        let created_dir = db_dir
            .as_ref()
            .is_some_and(|dir| !dir.try_exists().unwrap_or(true));
        if let Some(ref dir) = db_dir {
            std::fs::create_dir_all(dir)
                .map_err(|e| ServiceError::Internal(format!("failed to create directory: {e}")))?;
            // Write options.json before the engine creates data.grafeo, so a
            // crash can only leave options.json without data.grafeo (which the
            // startup scan skips), never the reverse.
            let stored = StoredOptions {
                database_type: req.database_type,
                options: resolved.clone(),
            };
            if let Err(e) = write_stored_options(dir, &stored) {
                rollback_create(dir, created_dir);
                return Err(e);
            }
        }

        tracing::info!(
            name = %name,
            database_type = %req.database_type,
            storage_mode = ?req.storage_mode,
            memory_limit = resolved.memory_limit_bytes.unwrap_or(DEFAULT_MEMORY_LIMIT),
            "Creating database"
        );

        // Engine creation may fail if a recently-deleted database hasn't fully
        // released its resources yet (memory allocator, WAL flush, worker thread
        // join). Retry once after a brief pause to handle this race.
        let db = match GrafeoDB::with_config(config.clone()) {
            Ok(db) => db,
            Err(first_err) => {
                tracing::debug!(
                    name = %name,
                    error = %first_err,
                    "Engine creation failed, retrying after brief pause"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
                match GrafeoDB::with_config(config) {
                    Ok(db) => db,
                    Err(e) => {
                        if let Some(ref dir) = db_dir {
                            rollback_create(dir, created_dir);
                        }
                        return Err(ServiceError::Internal(format!(
                            "failed to create database after retry: {e}"
                        )));
                    }
                }
            }
        };

        // Schema loading (if applicable)
        if let Some(ref schema_bytes) = schema_bytes {
            let schema_result = crate::schema::load_schema(req.database_type, schema_bytes, &db);
            if let Err(e) = schema_result {
                // Rollback: close and remove what this call created
                let _ = db.close();
                if let Some(ref dir) = db_dir {
                    rollback_create(dir, created_dir);
                }
                return Err(e);
            }
        }

        let metadata = metadata_for(req.database_type, req.storage_mode, &resolved);

        self.databases.insert(
            name.clone(),
            Arc::new(DatabaseEntry::new(Arc::new(db), metadata)),
        );

        Ok(())
    }

    /// Deletes a database by name. The `"default"` database cannot be deleted.
    ///
    /// The engine is closed and the `Arc<DatabaseEntry>` is explicitly dropped
    /// before any on-disk cleanup, ensuring that internal engine resources
    /// (memory allocator, WAL, worker threads) are fully released. This
    /// prevents resource contention if a new database is created immediately
    /// after deletion.
    pub fn delete(&self, name: &str) -> Result<(), ServiceError> {
        if self.read_only {
            return Err(ServiceError::ReadOnly);
        }

        if name == "default" {
            return Err(ServiceError::BadRequest(
                "cannot delete the default database".to_string(),
            ));
        }

        let removed = self.databases.remove(name);
        if removed.is_none() {
            return Err(ServiceError::NotFound(format!(
                "database '{name}' not found"
            )));
        }

        let (_, entry) = removed.unwrap();

        // Close the engine
        if let Err(e) = entry.db().close() {
            tracing::warn!(name = %name, error = %e, "Error closing database");
        }

        // Explicitly drop the Arc to ensure the engine is fully released
        // before we touch the filesystem. If other references exist (e.g.,
        // stale sessions), this won't be the final drop, but we've already
        // removed from the registry so new lookups will fail.
        drop(entry);

        // Remove on-disk data if persistent
        if let Some(ref dir) = self.data_dir {
            let db_dir = dir.join(name);
            if db_dir.exists()
                && let Err(e) = std::fs::remove_dir_all(&db_dir)
            {
                tracing::warn!(name = %name, error = %e, "Failed to remove database directory");
            }
        }

        tracing::info!(name = %name, "Database deleted");
        Ok(())
    }

    /// Lists all databases with summary info.
    pub fn list(&self) -> Vec<crate::types::DatabaseSummary> {
        let mut result: Vec<crate::types::DatabaseSummary> = self
            .databases
            .iter()
            .map(|entry| {
                let name = entry.key().clone();
                let e = entry.value();
                let db = e.db();
                // One database that cannot be read (closing for a restore)
                // must not fail the whole listing.
                let count = |what: &str, result: grafeo_common::Result<usize>| {
                    result.unwrap_or_else(|err| {
                        tracing::warn!(name = %name, error = %err, "Failed to read the {what} count");
                        0
                    })
                };
                crate::types::DatabaseSummary {
                    node_count: count("node", db.node_count()),
                    edge_count: count("edge", db.edge_count()),
                    name,
                    persistent: db.path().is_some(),
                    database_type: e.metadata.database_type.clone(),
                }
            })
            .collect();
        result.sort_by(|a, b| a.name.cmp(&b.name));
        result
    }

    /// Removes a database entry for exclusive access (e.g. compaction).
    ///
    /// Returns the owned `DatabaseEntry` after verifying exclusive ownership
    /// of both the outer and inner Arcs. The entry is removed from the
    /// registry, so the caller **must** re-insert it via [`reinsert`](Self::reinsert) when
    /// done, even on failure.
    pub fn take_exclusive(&self, name: &str) -> Result<DatabaseEntry, ServiceError> {
        let (_, entry) = self
            .databases
            .remove(name)
            .ok_or_else(|| ServiceError::NotFound(format!("database '{name}' not found")))?;

        match Arc::try_unwrap(entry) {
            Ok(db_entry) => {
                // load_full() bumps the strong count by 1, so the expected
                // count when nobody else holds a reference is 2: one inside
                // the ArcSwap and one from this load_full() call.
                let db_arc = db_entry.db();
                if Arc::strong_count(&db_arc) > 2 {
                    drop(db_arc);
                    self.databases.insert(name.to_string(), Arc::new(db_entry));
                    return Err(ServiceError::Conflict(
                        "database is in use by active sessions, cannot compact".to_string(),
                    ));
                }
                drop(db_arc);
                Ok(db_entry)
            }
            Err(still_shared) => {
                self.databases.insert(name.to_string(), still_shared);
                Err(ServiceError::Conflict(
                    "database is in use by active sessions, cannot compact".to_string(),
                ))
            }
        }
    }

    /// Re-inserts a database entry previously removed via
    /// [`take_exclusive`](Self::take_exclusive).
    pub fn reinsert(&self, name: String, entry: DatabaseEntry) {
        self.databases.insert(name, Arc::new(entry));
    }

    /// Returns the data directory, if configured.
    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// Returns whether the manager is in read-only mode.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Returns the total memory allocated across all databases.
    pub fn total_allocated_memory(&self) -> usize {
        self.databases
            .iter()
            .filter_map(|e| e.value().db().memory_limit())
            .sum()
    }

    /// Collects Prometheus metrics from all database engines.
    ///
    /// Each metric line is labelled with `database="<name>"` so that
    /// per-database breakdowns are available in Prometheus/Grafana.
    /// Returns `None` when the `metrics` engine feature is not compiled in.
    pub fn engine_prometheus_metrics(&self) -> Option<String> {
        #[cfg(feature = "metrics")]
        {
            let mut output = String::new();
            let mut seen_headers = std::collections::HashSet::new();
            for entry in &self.databases {
                let name = entry.key();
                let text = entry.value().db().metrics_prometheus();
                if text.is_empty() {
                    continue;
                }
                for line in text.lines() {
                    if line.starts_with("# ") {
                        // Deduplicate HELP/TYPE headers across databases
                        if seen_headers.insert(line.to_string()) {
                            output.push_str(line);
                            output.push('\n');
                        }
                    } else if line.is_empty() {
                        output.push('\n');
                    } else {
                        // Inject database label into metric lines
                        // e.g. "grafeo_query_count 42" -> "grafeo_query_count{database=\"default\"} 42"
                        // e.g. "grafeo_x{lang=\"gql\"} 1" -> "grafeo_x{database=\"default\",lang=\"gql\"} 1"
                        if let Some(brace_pos) = line.find('{') {
                            // Already has labels: insert database label after opening brace
                            output.push_str(&line[..=brace_pos]);
                            output.push_str("database=\"");
                            output.push_str(name);
                            output.push_str("\",");
                            output.push_str(&line[brace_pos + 1..]);
                        } else if let Some(space_pos) = line.find(' ') {
                            // No labels: insert {database="name"} before the space
                            output.push_str(&line[..space_pos]);
                            output.push('{');
                            output.push_str("database=\"");
                            output.push_str(name);
                            output.push_str("\"}");

                            output.push_str(&line[space_pos..]);
                        } else {
                            output.push_str(line);
                        }
                        output.push('\n');
                    }
                }
            }
            if output.is_empty() {
                None
            } else {
                Some(output)
            }
        }
        #[cfg(not(feature = "metrics"))]
        {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DatabaseOptions;

    #[test]
    fn test_name_validation() {
        assert!(is_valid_name("default"));
        assert!(is_valid_name("my-db"));
        assert!(is_valid_name("my_db_123"));
        assert!(is_valid_name("A"));

        assert!(!is_valid_name(""));
        assert!(!is_valid_name("123abc")); // starts with digit
        assert!(!is_valid_name("-abc")); // starts with hyphen
        assert!(!is_valid_name("a b")); // space
        assert!(!is_valid_name("a".repeat(65).as_str())); // too long
    }

    #[test]
    fn test_in_memory_manager() {
        let mgr = DatabaseManager::new(None, false);
        assert!(mgr.get("default").is_some());

        let req = CreateDatabaseRequest {
            name: "test".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions::default(),
            schema_file: None,
            schema_filename: None,
        };
        mgr.create(&req).unwrap();
        assert!(mgr.get("test").is_some());

        // Check metadata
        let entry = mgr.get("test").unwrap();
        assert_eq!(entry.metadata.database_type, "lpg");
        assert_eq!(entry.metadata.storage_mode, "in-memory");

        // Duplicate
        assert!(mgr.create(&req).is_err());

        // List
        let list = mgr.list();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "default");
        assert_eq!(list[1].name, "test");
        assert_eq!(list[1].database_type, "lpg");

        // Delete
        mgr.delete("test").unwrap();
        assert!(mgr.get("test").is_none());

        // Cannot delete default
        assert!(mgr.delete("default").is_err());
    }

    #[test]
    fn test_delete_then_recreate() {
        let mgr = DatabaseManager::new(None, false);
        let req = CreateDatabaseRequest {
            name: "ephemeral".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions::default(),
            schema_file: None,
            schema_filename: None,
        };

        // Create, delete, immediately recreate: exercises the close barrier
        mgr.create(&req).unwrap();
        assert!(mgr.get("ephemeral").is_some());

        mgr.delete("ephemeral").unwrap();
        assert!(mgr.get("ephemeral").is_none());

        // Should succeed without resource contention
        mgr.create(&req).unwrap();
        assert!(mgr.get("ephemeral").is_some());
    }

    #[test]
    fn test_persistent_rejected_without_data_dir() {
        let mgr = DatabaseManager::new(None, false);
        let req = CreateDatabaseRequest {
            name: "persist-test".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::Persistent,
            options: DatabaseOptions::default(),
            schema_file: None,
            schema_filename: None,
        };
        let err = mgr.create(&req).unwrap_err();
        assert!(format!("{err:?}").contains("data-dir"));
    }

    // -----------------------------------------------------------------------
    // DatabaseEntry state and ArcSwap
    // -----------------------------------------------------------------------

    #[test]
    fn entry_starts_available() {
        let db = Arc::new(GrafeoDB::new_in_memory());
        let entry = DatabaseEntry::new(db, DatabaseMetadata::default());
        assert!(!entry.is_restoring());
    }

    #[test]
    fn entry_set_restoring_and_available() {
        let db = Arc::new(GrafeoDB::new_in_memory());
        let entry = DatabaseEntry::new(db, DatabaseMetadata::default());

        assert!(entry.set_restoring());
        assert!(entry.is_restoring());
        // Double set returns false
        assert!(!entry.set_restoring());

        entry.set_available();
        assert!(!entry.is_restoring());
    }

    #[test]
    fn entry_swap_db() {
        let db1 = Arc::new(GrafeoDB::new_in_memory());
        let entry = DatabaseEntry::new(db1, DatabaseMetadata::default());
        let count_before = entry.db().node_count().unwrap();

        let db2 = Arc::new(GrafeoDB::new_in_memory());
        entry.swap_db(db2);
        let count_after = entry.db().node_count().unwrap();

        // Both empty, but the handle was swapped (no panic, correct behavior)
        assert_eq!(count_before, 0);
        assert_eq!(count_after, 0);
    }

    #[test]
    fn entry_into_parts() {
        let db = Arc::new(GrafeoDB::new_in_memory());
        let entry = DatabaseEntry::new(db, DatabaseMetadata::default());
        let (arc, meta) = entry.into_parts();
        assert_eq!(arc.node_count().unwrap(), 0);
        assert_eq!(meta.database_type, "lpg");
    }

    #[test]
    fn entry_db_returns_handle() {
        let db = Arc::new(GrafeoDB::new_in_memory());
        let entry = DatabaseEntry::new(db, DatabaseMetadata::default());
        // load_full returns a usable Arc
        let handle = entry.db();
        assert_eq!(handle.node_count().unwrap(), 0);
    }

    // -----------------------------------------------------------------------
    // get_available
    // -----------------------------------------------------------------------

    // -----------------------------------------------------------------------
    // Persistent mode + migration
    // -----------------------------------------------------------------------

    #[test]
    fn persistent_manager_creates_data_grafeo() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        assert!(mgr.get("default").is_some());
        // Should use data.grafeo, not grafeo.db
        assert!(dir.path().join("default").join("data.grafeo").exists());
        assert!(!dir.path().join("default").join("grafeo.db").exists());
    }

    #[test]
    fn persistent_manager_read_only() {
        let dir = tempfile::tempdir().unwrap();
        // First create a writable manager to set up the database
        {
            let _mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        }
        // Now open in read-only mode
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), true);
        assert!(mgr.get("default").is_some());
        assert!(mgr.is_read_only());
    }

    #[test]
    fn migrate_grafeo_db_to_data_grafeo() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("mydb");
        std::fs::create_dir_all(&db_dir).unwrap();

        // Create a database at the old path
        let old_path = db_dir.join("grafeo.db");
        {
            let db = GrafeoDB::open(old_path.to_str().unwrap()).unwrap();
            db.session().execute("INSERT (:Test {v: 1})").unwrap();
            db.close().ok();
        }
        assert!(old_path.exists());

        // Opening the manager should migrate it
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);

        // Old file should be gone, new file should exist
        assert!(!old_path.exists());
        assert!(db_dir.join("data.grafeo").exists());

        // Data should still be accessible
        let entry = mgr.get("mydb").unwrap();
        assert_eq!(entry.db().node_count().unwrap(), 1);
    }

    #[test]
    fn migrate_grafeo_db_with_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("waldb");
        std::fs::create_dir_all(&db_dir).unwrap();

        // Create old database
        let old_path = db_dir.join("grafeo.db");
        {
            let db = GrafeoDB::open(old_path.to_str().unwrap()).unwrap();
            db.close().ok();
        }

        // Create a fake WAL sidecar
        let old_wal = db_dir.join("grafeo.db.wal");
        std::fs::create_dir_all(&old_wal).unwrap();
        std::fs::write(old_wal.join("wal_entry"), b"wal data").unwrap();

        let _mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);

        // WAL should also be migrated
        assert!(!old_wal.exists());
        assert!(db_dir.join("data.grafeo.wal").exists());
    }

    #[test]
    fn migrate_flat_layout_to_default_subdir() {
        let dir = tempfile::tempdir().unwrap();

        // Create a database in the old flat layout (grafeo.db at root)
        let flat_path = dir.path().join("grafeo.db");
        {
            let db = GrafeoDB::open(flat_path.to_str().unwrap()).unwrap();
            db.session().execute("INSERT (:Flat {v: 42})").unwrap();
            db.close().ok();
        }

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);

        // Flat file should be gone, default subdir should have data.grafeo
        assert!(!flat_path.exists());
        assert!(dir.path().join("default").join("data.grafeo").exists());

        let entry = mgr.get("default").unwrap();
        assert_eq!(entry.db().node_count().unwrap(), 1);
    }

    #[test]
    fn read_only_rejects_create() {
        let dir = tempfile::tempdir().unwrap();
        // Create writable first to set up default
        {
            let _mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        }
        // Reopen read-only
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), true);
        let req = CreateDatabaseRequest {
            name: "new-db".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions::default(),
            schema_file: None,
            schema_filename: None,
        };
        assert!(matches!(mgr.create(&req), Err(ServiceError::ReadOnly)));
    }

    #[test]
    fn read_only_rejects_delete() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
            let req = CreateDatabaseRequest {
                name: "todelete".to_string(),
                database_type: DatabaseType::Lpg,
                storage_mode: StorageMode::Persistent,
                options: DatabaseOptions::default(),
                schema_file: None,
                schema_filename: None,
            };
            mgr.create(&req).unwrap();
        }
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), true);
        assert!(matches!(
            mgr.delete("todelete"),
            Err(ServiceError::ReadOnly)
        ));
    }

    #[test]
    fn read_only_preserves_data() {
        let dir = tempfile::tempdir().unwrap();
        // Write data
        {
            let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
            let entry = mgr.get("default").unwrap();
            entry
                .db()
                .session()
                .execute("INSERT (:RoTest {v: 99})")
                .unwrap();
            assert_eq!(entry.db().node_count().unwrap(), 1);
        }
        // Reopen read-only and verify data is preserved
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), true);
        let entry = mgr.get("default").unwrap();
        assert_eq!(entry.db().node_count().unwrap(), 1);
    }

    // -----------------------------------------------------------------------
    // parse_durability
    // -----------------------------------------------------------------------

    #[test]
    fn parse_durability_all_modes() {
        assert!(matches!(parse_durability("sync"), Ok(DurabilityMode::Sync)));
        assert!(matches!(
            parse_durability("nosync"),
            Ok(DurabilityMode::NoSync)
        ));
        assert!(parse_durability("batch").is_ok());
        assert!(matches!(
            parse_durability("adaptive"),
            Ok(DurabilityMode::Adaptive { .. })
        ));
    }

    #[test]
    fn parse_durability_case_insensitive() {
        assert!(parse_durability("SYNC").is_ok());
        assert!(parse_durability("Batch").is_ok());
    }

    #[test]
    fn parse_durability_invalid() {
        let err = parse_durability("unknown").unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)));
    }

    #[test]
    fn get_available_returns_entry() {
        let mgr = DatabaseManager::new(None, false);
        let entry = mgr.get_available("default").unwrap();
        assert!(!entry.is_restoring());
    }

    #[test]
    fn get_available_not_found() {
        let mgr = DatabaseManager::new(None, false);
        let err = mgr.get_available("nonexistent").unwrap_err();
        assert!(matches!(err, ServiceError::NotFound(_)));
    }

    #[test]
    fn get_available_returns_unavailable_when_restoring() {
        let mgr = DatabaseManager::new(None, false);
        let entry = mgr.get("default").unwrap();
        entry.set_restoring();

        let err = mgr.get_available("default").unwrap_err();
        assert!(matches!(err, ServiceError::Unavailable(_)));

        // Cleanup
        entry.set_available();
    }

    // VectorStore `force_disk` needs the vector-index feature (engine 0.6.2
    // spills only the vector store, and only with `wal` + `vector-index`).
    #[cfg(all(feature = "wal", feature = "vector-index"))]
    #[test]
    fn create_database_with_section_tier_overrides() {
        use std::collections::HashMap;

        let mgr = DatabaseManager::new(None, false);

        let mut section_tiers = HashMap::new();
        section_tiers.insert("VectorStore".to_string(), "force_disk".to_string());
        section_tiers.insert("CompactStore".to_string(), "auto".to_string());

        let req = CreateDatabaseRequest {
            name: "tiered".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions {
                section_tiers: Some(section_tiers),
                ..Default::default()
            },
            schema_file: None,
            schema_filename: None,
        };

        mgr.create(&req).expect("create succeeds");
        assert!(mgr.get("tiered").is_some());
    }

    #[test]
    fn create_database_rejects_unknown_section_tier_name() {
        use std::collections::HashMap;

        let mgr = DatabaseManager::new(None, false);

        let mut section_tiers = HashMap::new();
        section_tiers.insert("NotASection".to_string(), "auto".to_string());

        let req = CreateDatabaseRequest {
            name: "bad".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions {
                section_tiers: Some(section_tiers),
                ..Default::default()
            },
            schema_file: None,
            schema_filename: None,
        };

        let err = mgr.create(&req).expect_err("invalid section");
        assert!(matches!(err, ServiceError::BadRequest(_)));
    }

    #[test]
    fn create_database_rejects_unknown_tier_value() {
        use std::collections::HashMap;

        let mgr = DatabaseManager::new(None, false);

        let mut section_tiers = HashMap::new();
        section_tiers.insert("VectorStore".to_string(), "frozen".to_string());

        let req = CreateDatabaseRequest {
            name: "bad2".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions {
                section_tiers: Some(section_tiers),
                ..Default::default()
            },
            schema_file: None,
            schema_filename: None,
        };

        let err = mgr.create(&req).expect_err("invalid tier");
        assert!(matches!(err, ServiceError::BadRequest(_)));
    }

    fn persistent_request(name: &str, options: DatabaseOptions) -> CreateDatabaseRequest {
        CreateDatabaseRequest {
            name: name.to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::Persistent,
            options,
            schema_file: None,
            schema_filename: None,
        }
    }

    #[test]
    fn memory_limit_survives_restart() {
        // grafeo-server#67, the reproduction from the issue.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let limit = 128 * 1024 * 1024;
        {
            let mgr = DatabaseManager::new(Some(path), false);
            let options = DatabaseOptions {
                memory_limit_bytes: Some(limit),
                ..Default::default()
            };
            mgr.create(&persistent_request("capped", options)).unwrap();
            assert_eq!(mgr.get("capped").unwrap().db().memory_limit(), Some(limit));
        }
        let mgr = DatabaseManager::new(Some(path), false);
        assert_eq!(mgr.get("capped").unwrap().db().memory_limit(), Some(limit));
        assert!(mgr.total_allocated_memory() >= limit);
    }

    #[test]
    fn create_refuses_zero_threads() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let options = DatabaseOptions {
            threads: Some(0),
            ..Default::default()
        };
        let err = mgr
            .create(&persistent_request("zero", options))
            .unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)), "{err:?}");
        assert!(mgr.get("zero").is_none());
    }

    #[test]
    fn creation_options_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let mut section_tiers = std::collections::HashMap::new();
        section_tiers.insert("VectorStore".to_string(), "force_ram".to_string());
        {
            let mgr = DatabaseManager::new(Some(path), false);
            let options = DatabaseOptions {
                backward_edges: Some(false),
                threads: Some(2),
                wal_durability: Some("sync".to_string()),
                section_tiers: Some(section_tiers),
                ..Default::default()
            };
            mgr.create(&persistent_request("tuned", options)).unwrap();
        }
        let stored = std::fs::read_to_string(dir.path().join("tuned").join(OPTIONS_FILE)).unwrap();
        assert!(stored.contains("\"backward_edges\": false"), "{stored}");

        let mgr = DatabaseManager::new(Some(path), false);
        let entry = mgr.get("tuned").unwrap();
        assert!(!entry.metadata.backward_edges);
        assert_eq!(entry.metadata.threads, 2);
        assert_eq!(entry.metadata.database_type, "lpg");
        // The default limit is resolved at creation, so it survives too.
        assert_eq!(entry.db().memory_limit(), Some(DEFAULT_MEMORY_LIMIT));
    }

    #[test]
    fn read_only_restart_applies_stored_options() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let limit = 64 * 1024 * 1024;
        {
            let mgr = DatabaseManager::new(Some(path), false);
            let options = DatabaseOptions {
                memory_limit_bytes: Some(limit),
                ..Default::default()
            };
            mgr.create(&persistent_request("capped", options)).unwrap();
        }
        let mgr = DatabaseManager::new(Some(path), true);
        assert_eq!(mgr.get("capped").unwrap().db().memory_limit(), Some(limit));
    }

    #[test]
    fn database_without_options_file_still_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            mgr.create(&persistent_request("legacy", DatabaseOptions::default()))
                .unwrap();
        }
        std::fs::remove_file(dir.path().join("legacy").join(OPTIONS_FILE)).unwrap();

        let mgr = DatabaseManager::new(Some(path), false);
        let entry = mgr
            .get("legacy")
            .expect("a store without options.json must still open");
        // The database file keeps the limit it was created with (engine 0.6,
        // grafeo#551): options.json is no longer what keeps it.
        assert_eq!(entry.db().memory_limit(), Some(DEFAULT_MEMORY_LIMIT));
        assert!(entry.metadata.backward_edges);
    }

    #[test]
    fn unreadable_options_file_falls_back_to_engine_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            mgr.create(&persistent_request("garbled", DatabaseOptions::default()))
                .unwrap();
        }
        std::fs::write(dir.path().join("garbled").join(OPTIONS_FILE), "{ not json").unwrap();

        let mgr = DatabaseManager::new(Some(path), false);
        let entry = mgr
            .get("garbled")
            .expect("a bad options.json must not keep the database closed");
        // The engine defaults, with what the database file keeps (grafeo#551).
        assert_eq!(entry.db().memory_limit(), Some(DEFAULT_MEMORY_LIMIT));
    }

    #[test]
    fn invalid_section_tier_leaves_no_directory() {
        // PR #69 review item 2: options are validated before the database
        // directory exists, so bad requests cannot litter the data directory.
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let mut section_tiers = std::collections::HashMap::new();
        section_tiers.insert("VectorStore".to_string(), "frozen".to_string());
        let options = DatabaseOptions {
            section_tiers: Some(section_tiers),
            ..Default::default()
        };
        let err = mgr.create(&persistent_request("bad", options)).unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)));
        assert!(!dir.path().join("bad").exists());
    }

    #[test]
    fn in_memory_database_writes_no_options_file() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        mgr.create(&CreateDatabaseRequest {
            name: "scratch".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions::default(),
            schema_file: None,
            schema_filename: None,
        })
        .unwrap();
        assert!(!dir.path().join("scratch").exists());
    }

    #[test]
    fn options_file_exists_before_the_database_file() {
        // cubic 4178501194: a crash between engine creation and the options
        // write must not leave a data.grafeo without options.json. Writing
        // the options first means a crash can only leave options.json without
        // data.grafeo, which the startup scan skips.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let db_dir = dir.path().join("half");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join(OPTIONS_FILE), "{}").unwrap();

        let mgr = DatabaseManager::new(Some(path), false);
        assert!(
            mgr.get("half").is_none(),
            "a directory without data.grafeo is skipped"
        );

        // Creating the same name later works and rewrites options.json.
        let options = DatabaseOptions {
            memory_limit_bytes: Some(64 * 1024 * 1024),
            ..Default::default()
        };
        mgr.create(&persistent_request("half", options)).unwrap();
        drop(mgr);
        let mgr = DatabaseManager::new(Some(path), false);
        assert_eq!(
            mgr.get("half").unwrap().db().memory_limit(),
            Some(64 * 1024 * 1024)
        );
    }

    fn dir_listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[cfg(feature = "json-schema")]
    #[test]
    fn failed_create_in_existing_dir_keeps_other_files() {
        // A directory that exists without a database (for example one the
        // startup scan skipped) keeps its files when the create fails after
        // the directory step; only what the call wrote is removed.
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("keep");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("sentinel.txt"), "precious").unwrap();

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let mut req = persistent_request("keep", DatabaseOptions::default());
        req.database_type = DatabaseType::JsonSchema;
        req.schema_file = Some(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"this is not json",
        ));
        let err = mgr.create(&req).unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)), "got: {err}");

        assert!(mgr.get("keep").is_none());
        assert_eq!(dir_listing(&db_dir), vec!["sentinel.txt".to_string()]);
        assert_eq!(
            std::fs::read_to_string(db_dir.join("sentinel.txt")).unwrap(),
            "precious"
        );
    }

    #[test]
    fn create_refuses_to_adopt_existing_database_file() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("old");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("data.grafeo"), b"not a real database").unwrap();
        let before = dir_listing(&db_dir);

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        assert!(mgr.get("old").is_none(), "a corrupt database is skipped");
        let err = mgr
            .create(&persistent_request("old", DatabaseOptions::default()))
            .unwrap_err();
        assert!(matches!(err, ServiceError::Conflict(_)), "got: {err}");

        assert_eq!(dir_listing(&db_dir), before);
        assert_eq!(
            std::fs::metadata(db_dir.join("data.grafeo")).unwrap().len(),
            b"not a real database".len() as u64
        );
    }

    #[test]
    fn create_with_invalid_base64_schema_leaves_no_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let mut req = persistent_request("b64", DatabaseOptions::default());
        req.schema_file = Some("!!! not base64 !!!".to_string());
        let err = mgr.create(&req).unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)), "got: {err}");
        assert!(!dir.path().join("b64").exists());
    }

    // Engine 0.6.2 spills only the vector store, and only with `wal` +
    // `vector-index`; on a build missing either, the create is a 400 naming
    // them, not a 500 from the engine at open.
    #[cfg(not(all(feature = "wal", feature = "vector-index")))]
    #[test]
    fn create_rejects_vector_store_force_disk_without_the_feature() {
        let mgr = DatabaseManager::new(None, false);
        let req = CreateDatabaseRequest {
            name: "v".to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode: StorageMode::InMemory,
            options: DatabaseOptions {
                section_tiers: Some(
                    [("VectorStore".to_string(), "force_disk".to_string())]
                        .into_iter()
                        .collect(),
                ),
                ..Default::default()
            },
            schema_file: None,
            schema_filename: None,
        };
        let err = mgr.create(&req).expect_err("force_disk must be rejected");
        let ServiceError::BadRequest(msg) = err else {
            panic!("expected BadRequest, got: {err}");
        };
        assert!(msg.contains("wal") && msg.contains("vector-index"), "{msg}");
    }

    #[test]
    fn create_rejects_force_disk_for_sections_that_cannot_spill() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);

        for section in ["Catalog", "LpgStore", "RdfStore"] {
            let mut req = persistent_request("nospill", DatabaseOptions::default());
            req.options.section_tiers = Some(
                [(section.to_string(), "force_disk".to_string())]
                    .into_iter()
                    .collect(),
            );
            let err = mgr.create(&req).expect_err("force_disk must be rejected");
            let ServiceError::BadRequest(msg) = err else {
                panic!("expected BadRequest, got: {err}");
            };
            assert_eq!(
                msg,
                format!(
                    "section '{section}' cannot be kept on disk: only the vector store \
                     spills, and only in a server built with the 'wal' and 'vector-index' features"
                )
            );
            assert!(mgr.get("nospill").is_none());
            assert!(!dir.path().join("nospill").exists());
        }

        // auto and force_ram stay valid for every section.
        let mut req = persistent_request("fine", DatabaseOptions::default());
        req.options.section_tiers = Some(
            [
                ("LpgStore".to_string(), "force_ram".to_string()),
                ("Catalog".to_string(), "auto".to_string()),
            ]
            .into_iter()
            .collect(),
        );
        mgr.create(&req).unwrap();
    }

    #[test]
    fn create_refuses_a_leftover_wal_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("orphan");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("data.grafeo.wal"), b"unreplayed").unwrap();
        let before = dir_listing(&db_dir);

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let err = mgr
            .create(&persistent_request("orphan", DatabaseOptions::default()))
            .unwrap_err();
        assert!(matches!(err, ServiceError::Conflict(_)), "got: {err}");

        assert_eq!(dir_listing(&db_dir), before);
        assert_eq!(
            std::fs::read(db_dir.join("data.grafeo.wal")).unwrap(),
            b"unreplayed"
        );
    }

    #[test]
    fn create_refuses_the_copy_an_older_server_opens() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("kept");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("data.grafeo.pre-0.6.4"), b"0.6.3 file").unwrap();
        let before = dir_listing(&db_dir);

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let err = mgr
            .create(&persistent_request("kept", DatabaseOptions::default()))
            .unwrap_err();
        assert!(matches!(err, ServiceError::Conflict(_)), "got: {err}");
        assert_eq!(dir_listing(&db_dir), before);
    }

    #[test]
    fn create_refuses_a_legacy_wal_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("legacy");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("grafeo.db.wal"), b"unreplayed").unwrap();
        let before = dir_listing(&db_dir);

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        assert!(mgr.get("legacy").is_none(), "a WAL alone is not opened");
        let err = mgr
            .create(&persistent_request("legacy", DatabaseOptions::default()))
            .unwrap_err();
        assert!(matches!(err, ServiceError::Conflict(_)), "got: {err}");

        assert_eq!(dir_listing(&db_dir), before);
        assert_eq!(
            std::fs::read(db_dir.join("grafeo.db.wal")).unwrap(),
            b"unreplayed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn create_refuses_a_dangling_database_link() {
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("linked");
        std::fs::create_dir_all(&db_dir).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let target = elsewhere.path().join("target.grafeo");
        std::os::unix::fs::symlink(&target, db_dir.join("data.grafeo")).unwrap();
        let before = dir_listing(&db_dir);

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        assert!(mgr.get("linked").is_none(), "a dangling link is not opened");
        let err = mgr
            .create(&persistent_request("linked", DatabaseOptions::default()))
            .unwrap_err();
        assert!(matches!(err, ServiceError::Conflict(_)), "got: {err}");

        assert_eq!(dir_listing(&db_dir), before);
        let link = std::fs::symlink_metadata(db_dir.join("data.grafeo")).unwrap();
        assert!(link.file_type().is_symlink(), "the link is left as it was");
        assert!(
            std::fs::symlink_metadata(&target).is_err(),
            "nothing is created where the link points"
        );
    }

    #[test]
    fn create_refuses_a_name_being_created_and_releases_it_afterwards() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let req = persistent_request("busy", DatabaseOptions::default());

        {
            let _held = mgr.reserve_name("busy").unwrap();
            let err = mgr.create(&req).unwrap_err();
            assert!(matches!(err, ServiceError::Conflict(_)), "got: {err}");
            assert!(!dir.path().join("busy").exists(), "nothing is touched");
        }

        // The guard released the name, and a finished create releases it too.
        mgr.create(&req).unwrap();
        mgr.delete("busy").unwrap();
        mgr.create(&req).unwrap();
    }

    /// Writes a database holding one node, then moves its file to the
    /// pre-restore path the way a crash between the two renames of an epoch
    /// restore leaves it. Closing the engine removes the WAL, so the layout
    /// has no WAL sidecar; the WAL layouts are tested apart.
    fn orphan_with_one_node(data_dir: &Path, name: &str, create_it: bool) {
        {
            let mgr = DatabaseManager::new(Some(data_dir.to_str().unwrap()), false);
            if create_it {
                mgr.create(&persistent_request(name, DatabaseOptions::default()))
                    .unwrap();
            }
            mgr.get(name)
                .unwrap()
                .db()
                .session()
                .execute("INSERT (:Person {name: 'Alice'})")
                .unwrap();
        }
        let db_dir = data_dir.join(name);
        std::fs::rename(
            db_dir.join("data.grafeo"),
            db_dir.join("data.grafeo.pre-restore"),
        )
        .unwrap();
    }

    #[test]
    fn startup_recovers_an_orphaned_pre_restore_copy() {
        let dir = tempfile::tempdir().unwrap();
        orphan_with_one_node(dir.path(), "orphan", true);
        let db_dir = dir.path().join("orphan");

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let entry = mgr.get("orphan").expect("the original must come back");
        assert_eq!(entry.db().node_count().unwrap(), 1);
        assert!(!db_dir.join("data.grafeo.pre-restore").exists());
    }

    #[test]
    fn startup_recovers_an_orphaned_default_instead_of_recreating_it() {
        let dir = tempfile::tempdir().unwrap();
        orphan_with_one_node(dir.path(), "default", false);

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let entry = mgr.get("default").unwrap();
        assert_eq!(
            entry.db().node_count().unwrap(),
            1,
            "default must not be recreated empty"
        );
        assert!(
            !dir.path()
                .join("default")
                .join("data.grafeo.pre-restore")
                .exists()
        );
    }

    #[test]
    fn startup_leaves_both_files_when_a_live_database_exists() {
        let dir = tempfile::tempdir().unwrap();
        orphan_with_one_node(dir.path(), "both", true);
        let db_dir = dir.path().join("both");
        // A live database next to the pre-restore copy: an operator decides.
        {
            let live = GrafeoDB::open(db_dir.join("data.grafeo").to_str().unwrap()).unwrap();
            live.close().unwrap();
        }

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        assert_eq!(mgr.get("both").unwrap().db().node_count().unwrap(), 0);
        assert!(db_dir.join("data.grafeo.pre-restore").exists());
    }

    #[test]
    fn options_that_fail_engine_validation_open_with_engine_defaults() {
        // `configure` accepts zero memory; the engine's validation does not.
        // The database must still open.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            mgr.create(&persistent_request("zero", DatabaseOptions::default()))
                .unwrap();
        }
        let file = dir.path().join("zero").join(OPTIONS_FILE);
        let stored = std::fs::read_to_string(&file).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&stored).unwrap();
        json["options"]["memory_limit_bytes"] = serde_json::json!(0);
        std::fs::write(&file, json.to_string()).unwrap();

        let mgr = DatabaseManager::new(Some(path), false);
        let entry = mgr
            .get("zero")
            .expect("a stored file that fails validation must not keep the database closed");
        // The engine defaults, with what the database file keeps (grafeo#551).
        assert_eq!(entry.db().memory_limit(), Some(DEFAULT_MEMORY_LIMIT));
    }

    #[test]
    fn a_json_schema_database_keeps_its_graph_model_when_its_options_fall_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            mgr.create(&persistent_request("checked", DatabaseOptions::default()))
                .unwrap();
        }
        // A JSON Schema database whose stored options fail the engine's
        // validation.
        let file = dir.path().join("checked").join(OPTIONS_FILE);
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        json["database_type"] = serde_json::json!("JsonSchema");
        json["options"]["threads"] = serde_json::json!(0);
        std::fs::write(&file, json.to_string()).unwrap();

        let mgr = DatabaseManager::new(None, false);
        let (config, metadata) = mgr
            .reopen_config(&dir.path().join("checked").join("data.grafeo"))
            .unwrap();
        assert!(metadata.is_none(), "the options fell back");
        assert_eq!(config.graph_model(), grafeo_engine::GraphModel::Lpg);
    }

    #[test]
    fn options_with_an_unknown_tier_name_open_with_engine_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            mgr.create(&persistent_request("tiers", DatabaseOptions::default()))
                .unwrap();
        }
        let file = dir.path().join("tiers").join(OPTIONS_FILE);
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        json["options"]["section_tiers"] = serde_json::json!({ "NoSuchSection": "force_ram" });
        json["options"]["memory_limit_bytes"] = serde_json::json!(64 * 1024 * 1024);
        std::fs::write(&file, json.to_string()).unwrap();

        let mgr = DatabaseManager::new(Some(path), false);
        let entry = mgr
            .get("tiers")
            .expect("valid JSON that fails configure must not keep the database closed");
        // The whole file is ignored, not applied in part: the limit is the
        // one the database file keeps (grafeo#551).
        assert_eq!(entry.db().memory_limit(), Some(DEFAULT_MEMORY_LIMIT));
    }

    #[cfg(feature = "json-schema")]
    #[test]
    fn json_schema_database_type_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            let mut req = persistent_request("typed", DatabaseOptions::default());
            req.database_type = DatabaseType::JsonSchema;
            req.schema_file = Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                br#"{"definitions":{"Person":{"type":"object","properties":{"name":{"type":"string"}}}}}"#,
            ));
            mgr.create(&req).unwrap();
            assert_eq!(
                mgr.get("typed").unwrap().metadata.database_type,
                "json-schema"
            );
        }
        let mgr = DatabaseManager::new(Some(path), false);
        assert_eq!(
            mgr.get("typed").unwrap().metadata.database_type,
            "json-schema"
        );
    }

    #[cfg(feature = "json-schema")]
    #[test]
    fn create_with_an_invalid_schema_leaves_no_directory() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        let mut req = persistent_request("badschema", DatabaseOptions::default());
        req.database_type = DatabaseType::JsonSchema;
        req.schema_file = Some(base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            b"this is not json",
        ));
        let err = mgr.create(&req).unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)), "got: {err}");
        assert!(!dir.path().join("badschema").exists());
        assert!(mgr.get("badschema").is_none());
    }

    #[cfg(feature = "cdc")]
    #[test]
    fn reopen_config_keeps_cdc_on_a_primary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let db_file = dir.path().join("default").join("data.grafeo");
        let mgr = DatabaseManager::new(Some(path), false);
        assert!(!mgr.reopen_config(&db_file).unwrap().0.cdc_enabled());
        drop(mgr);
        let mgr = DatabaseManager::try_new_with_cdc(Some(path), false).unwrap();
        assert!(mgr.reopen_config(&db_file).unwrap().0.cdc_enabled());
    }

    /// A replication primary's databases capture changes: the default, one
    /// opened from the data directory and one created; a non-primary's don't.
    #[cfg(feature = "cdc")]
    #[test]
    fn a_primary_captures_on_every_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let request = |name: &str, storage_mode| CreateDatabaseRequest {
            name: name.to_string(),
            database_type: DatabaseType::Lpg,
            storage_mode,
            options: DatabaseOptions::default(),
            schema_file: None,
            schema_filename: None,
        };
        let capturing = |mgr: &DatabaseManager| {
            let mut names: Vec<(String, bool)> = mgr
                .databases
                .iter()
                .map(|entry| (entry.key().clone(), entry.value().db().is_cdc_enabled()))
                .collect();
            names.sort();
            names
        };

        let plain = DatabaseManager::new(Some(path), false);
        plain
            .create(&request("opened", StorageMode::Persistent))
            .unwrap();
        plain
            .create(&request("fresh", StorageMode::InMemory))
            .unwrap();
        assert_eq!(
            capturing(&plain),
            [
                ("default".to_string(), false),
                ("fresh".to_string(), false),
                ("opened".to_string(), false),
            ]
        );
        drop(plain);

        let primary = DatabaseManager::try_new_with_cdc(Some(path), false).unwrap();
        primary
            .create(&request("created", StorageMode::Persistent))
            .unwrap();
        primary
            .create(&request("fresh", StorageMode::InMemory))
            .unwrap();
        assert_eq!(
            capturing(&primary),
            [
                ("created".to_string(), true),
                ("default".to_string(), true),
                ("fresh".to_string(), true),
                ("opened".to_string(), true),
            ]
        );
        drop(primary);

        // Nothing is stored: started again as a non-primary, none captures.
        let plain = DatabaseManager::new(Some(path), false);
        assert!(
            capturing(&plain).iter().all(|(_, on)| !on),
            "{:?}",
            capturing(&plain)
        );

        let in_memory = DatabaseManager::try_new_with_cdc(None, false).unwrap();
        assert_eq!(capturing(&in_memory), [("default".to_string(), true)]);
    }

    #[cfg(all(feature = "wal", feature = "vector-index"))]
    #[test]
    fn section_tier_override_is_applied_on_reopen() {
        use grafeo_common::storage::{SectionType, TierOverride};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let mut section_tiers = std::collections::HashMap::new();
        section_tiers.insert("VectorStore".to_string(), "force_disk".to_string());
        {
            let mgr = DatabaseManager::new(Some(path), false);
            let options = DatabaseOptions {
                section_tiers: Some(section_tiers),
                ..Default::default()
            };
            mgr.create(&persistent_request("spilled", options)).unwrap();
        }

        let mgr = DatabaseManager::new(Some(path), false);
        let db_file = dir.path().join("spilled").join("data.grafeo");
        let (config, _) = mgr.reopen_config(&db_file).unwrap();
        let tier = config
            .section_configs()
            .get(&SectionType::VectorStore)
            .map(|c| c.tier);
        assert_eq!(tier, Some(TierOverride::ForceDisk));
        assert!(mgr.get("spilled").is_some());
    }

    /// Runs `DatabaseManager::new` and returns the panic message, or `None`
    /// when startup succeeded.
    fn startup_panic(data_dir: &Path) -> Option<String> {
        let path = data_dir.to_str().unwrap().to_string();
        let result = std::panic::catch_unwind(move || {
            let _ = DatabaseManager::new(Some(&path), false);
        });
        result.err().map(|payload| {
            payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
                .unwrap_or_default()
        })
    }

    #[test]
    fn startup_refuses_an_empty_default_next_to_an_orphaned_copy() {
        // Recovery is blocked: both sides have a WAL, so moving the copy back
        // would overwrite one of them.
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("default");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("data.grafeo.pre-restore"), b"original").unwrap();
        std::fs::write(db_dir.join("data.grafeo.pre-restore.wal"), b"original wal").unwrap();
        std::fs::create_dir_all(db_dir.join("data.grafeo.wal")).unwrap();
        std::fs::write(db_dir.join("data.grafeo.wal").join("segment"), b"live").unwrap();

        let message = startup_panic(dir.path()).expect("startup must refuse");
        assert!(
            message.contains("data.grafeo.pre-restore"),
            "the message names the path: {message}"
        );
        assert!(!db_dir.join("data.grafeo").exists(), "no empty default");
        assert_eq!(
            std::fs::read(db_dir.join("data.grafeo.pre-restore")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn a_lone_live_wal_next_to_a_pre_restore_copy_is_left_alone() {
        // The WAL may belong to a restored database that did not open, so
        // moving the copy back could replay it into the original.
        let dir = tempfile::tempdir().unwrap();
        let db_dir = dir.path().join("walled");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("data.grafeo.pre-restore"), b"original").unwrap();
        std::fs::write(db_dir.join("data.grafeo.wal"), b"live wal").unwrap();

        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);

        assert!(mgr.get("walled").is_none(), "the database is not opened");
        assert!(!db_dir.join("data.grafeo").exists());
        assert_eq!(
            std::fs::read(db_dir.join("data.grafeo.pre-restore")).unwrap(),
            b"original"
        );
        assert_eq!(
            std::fs::read(db_dir.join("data.grafeo.wal")).unwrap(),
            b"live wal"
        );
    }

    #[test]
    fn create_refuses_a_directory_with_an_orphaned_pre_restore_copy() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = DatabaseManager::new(Some(dir.path().to_str().unwrap()), false);
        // Placed after startup, which would have moved the copy back.
        let db_dir = dir.path().join("orphan");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(db_dir.join("data.grafeo.pre-restore"), b"original").unwrap();

        let err = mgr
            .create(&persistent_request("orphan", DatabaseOptions::default()))
            .unwrap_err();

        assert!(matches!(err, ServiceError::Conflict(_)), "got: {err}");
        assert_eq!(
            dir_listing(&db_dir),
            vec!["data.grafeo.pre-restore".to_string()]
        );
    }

    #[test]
    fn startup_recovery_leaves_everything_when_both_sides_have_a_wal() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in [
            ("data.grafeo.pre-restore", "original"),
            ("data.grafeo.pre-restore.wal", "original wal"),
            ("data.grafeo.wal", "live wal"),
        ] {
            std::fs::write(dir.path().join(name), content).unwrap();
        }

        crate::backup::recover_orphaned_pre_restore(dir.path(), false);

        assert!(!dir.path().join("data.grafeo").exists());
        assert_eq!(
            std::fs::read(dir.path().join("data.grafeo.wal")).unwrap(),
            b"live wal"
        );
        assert!(dir.path().join("data.grafeo.pre-restore").exists());
        assert!(dir.path().join("data.grafeo.pre-restore.wal").exists());
    }

    /// Rewrites a database's options.json to declare an RDF database and
    /// returns the bytes of its `data.grafeo`.
    #[cfg(not(feature = "triple-store"))]
    fn declare_rdf(data_dir: &Path, name: &str) -> Vec<u8> {
        let file = data_dir.join(name).join(OPTIONS_FILE);
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        json["database_type"] = serde_json::json!("Rdf");
        std::fs::write(&file, json.to_string()).unwrap();
        std::fs::read(data_dir.join(name).join("data.grafeo")).unwrap()
    }

    #[cfg(not(feature = "triple-store"))]
    #[test]
    fn rdf_database_stays_closed_without_the_triple_store() {
        // Opening the file with an LPG config would rewrite it without its
        // RDF section at the next checkpoint.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            mgr.create(&persistent_request("triples", DatabaseOptions::default()))
                .unwrap();
        }
        let before = declare_rdf(dir.path(), "triples");

        let mgr = DatabaseManager::new(Some(path), false);
        assert!(mgr.get("triples").is_none(), "it must stay closed");
        drop(mgr);
        assert_eq!(
            std::fs::read(dir.path().join("triples").join("data.grafeo")).unwrap(),
            before,
            "the file is untouched"
        );
        let Err(err) = DatabaseManager::new(Some(path), false)
            .reopen_config(&dir.path().join("triples").join("data.grafeo"))
        else {
            panic!("the stored config must be refused");
        };
        assert!(err.to_string().contains("triple store"), "got: {err}");
    }

    #[cfg(not(feature = "triple-store"))]
    #[test]
    fn rdf_default_database_stops_startup_instead_of_being_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        drop(DatabaseManager::new(Some(path), false));
        let before = declare_rdf_default(dir.path());

        let message = startup_panic(dir.path()).expect("startup must refuse");
        assert!(message.contains("data.grafeo"), "got: {message}");
        assert_eq!(
            std::fs::read(dir.path().join("default").join("data.grafeo")).unwrap(),
            before,
            "the file is untouched"
        );
    }

    /// `default` has no options.json, so write one that declares RDF.
    #[cfg(not(feature = "triple-store"))]
    fn declare_rdf_default(data_dir: &Path) -> Vec<u8> {
        let stored = StoredOptions {
            database_type: DatabaseType::Rdf,
            options: DatabaseOptions::default(),
        };
        write_stored_options(&data_dir.join("default"), &stored).unwrap();
        std::fs::read(data_dir.join("default").join("data.grafeo")).unwrap()
    }

    /// Rewrites options.json of `name` to declare RDF with `extra` merged
    /// into its options, and returns the bytes of its `data.grafeo`.
    #[cfg(not(feature = "triple-store"))]
    fn declare_rdf_with(data_dir: &Path, name: &str, extra: serde_json::Value) -> Vec<u8> {
        let file = data_dir.join(name).join(OPTIONS_FILE);
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        json["database_type"] = serde_json::json!("Rdf");
        for (key, value) in extra.as_object().unwrap() {
            json["options"][key] = value.clone();
        }
        std::fs::write(&file, json.to_string()).unwrap();
        std::fs::read(data_dir.join(name).join("data.grafeo")).unwrap()
    }

    #[cfg(not(feature = "triple-store"))]
    #[test]
    fn rdf_database_with_mistyped_options_stays_closed_without_the_triple_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        {
            let mgr = DatabaseManager::new(Some(path), false);
            mgr.create(&persistent_request("typed", DatabaseOptions::default()))
                .unwrap();
        }
        let file = dir.path().join("typed").join(OPTIONS_FILE);
        std::fs::write(
            &file,
            r#"{"database_type": "Rdf", "options": {"threads": "8"}}"#,
        )
        .unwrap();
        let before = std::fs::read(dir.path().join("typed").join("data.grafeo")).unwrap();

        let mgr = DatabaseManager::new(Some(path), false);
        assert!(mgr.get("typed").is_none(), "it must stay closed");
        drop(mgr);
        assert_eq!(
            std::fs::read(dir.path().join("typed").join("data.grafeo")).unwrap(),
            before,
            "the file is untouched"
        );
    }

    #[cfg(not(feature = "triple-store"))]
    #[test]
    fn rdf_database_with_ignored_options_stays_closed_without_the_triple_store() {
        // The fallbacks keep the stored graph model, so a value error or an
        // unknown name cannot turn an RDF file into a property graph.
        for (name, extra) in [
            ("zero_threads", serde_json::json!({ "threads": 0 })),
            (
                "bad_tier",
                serde_json::json!({ "section_tiers": { "NoSuchSection": "force_ram" } }),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().to_str().unwrap();
            {
                let mgr = DatabaseManager::new(Some(path), false);
                mgr.create(&persistent_request(name, DatabaseOptions::default()))
                    .unwrap();
            }
            let before = declare_rdf_with(dir.path(), name, extra);

            let mgr = DatabaseManager::new(Some(path), false);
            assert!(mgr.get(name).is_none(), "{name} must stay closed");
            drop(mgr);
            assert_eq!(
                std::fs::read(dir.path().join(name).join("data.grafeo")).unwrap(),
                before,
                "{name}: the file is untouched"
            );
        }
    }
}
