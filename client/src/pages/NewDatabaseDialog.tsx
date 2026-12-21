import { useEffect, useState } from "react";
import {
  Button, Checkbox, Dialog, Field, FieldSet, FileInput, Fold, NumberInput, Select, TextInput,
} from "@grafeo-db/ui";
import { api } from "../api/client";
import type { DatabaseType, SectionName, StorageMode, SystemResources, TierOverride } from "../types/api";
import { bytesText } from "../shell/format";
import { errorMessage } from "./common";

const TYPES: { value: DatabaseType; label: string; detail: string }[] = [
  { value: "Lpg", label: "LPG", detail: "labeled property graph" },
  { value: "Rdf", label: "RDF", detail: "triple store, queried with SPARQL" },
  { value: "OwlSchema", label: "OWL schema", detail: "RDF with an OWL ontology" },
  { value: "RdfsSchema", label: "RDFS schema", detail: "RDF with an RDFS schema" },
  { value: "JsonSchema", label: "JSON Schema", detail: "LPG with JSON Schema constraints" },
];
const MODES: { value: StorageMode; label: string }[] = [
  { value: "InMemory", label: "In memory" },
  { value: "Persistent", label: "Persistent" },
];
const SCHEMA_TYPES = new Set<DatabaseType>(["OwlSchema", "RdfsSchema", "JsonSchema"]);
const SECTIONS: SectionName[] = [
  "LpgStore", "RdfStore", "CompactStore", "VectorStore", "TextIndex", "RdfRing", "PropertyIndex", "Catalog",
];
/** Sections the engine cannot memory-map, so keeping them on disk is not offered. */
const NON_SPILLABLE = new Set<SectionName>(["Catalog", "LpgStore", "RdfStore"]);
const tierOptions = (section: SectionName): { value: TierOverride; label: string }[] => [
  { value: "auto", label: "Automatic" },
  { value: "force_ram", label: "Keep in RAM" },
  ...(NON_SPILLABLE.has(section) ? [] : [{ value: "force_disk" as const, label: "Keep on disk" }]),
];
const DURABILITY = [
  { value: "sync", label: "sync", detail: "every commit is on disk before it returns" },
  { value: "batch", label: "batch", detail: "commits are written in groups" },
  { value: "adaptive", label: "adaptive", detail: "batch under load, sync when quiet" },
  { value: "nosync", label: "nosync", detail: "the operating system decides" },
] as const;
type Durability = (typeof DURABILITY)[number]["value"];

const MB = 1024 * 1024;
const MIN_MEMORY_MB = 64;

/** A file's bytes as base64, for the JSON request body. */
async function base64(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

interface Props {
  open: boolean;
  onClose(): void;
  onCreated(name: string): void;
}

/**
 * New database: the name is the one field a database needs; every other option has the server's default and sits
 * under "More options".
 */
export default function NewDatabaseDialog(props: Props) {
  return props.open ? <OpenNewDatabaseDialog {...props} /> : null;
}

/** The open dialog: mounted only while open, so each opening starts from the server's defaults. */
function OpenNewDatabaseDialog({ onClose, onCreated }: Props) {
  const [resources, setResources] = useState<SystemResources | null>(null);
  const [resourcesError, setResourcesError] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [type, setType] = useState<DatabaseType>("Lpg");
  const [schemaFile, setSchemaFile] = useState<File | null>(null);
  const [storage, setStorage] = useState<StorageMode>("InMemory");
  const [memoryMb, setMemoryMb] = useState("");
  const [wal, setWal] = useState(false);
  const [durability, setDurability] = useState<Durability>("batch");
  const [backwardEdges, setBackwardEdges] = useState(true);
  const [tiers, setTiers] = useState<Partial<Record<SectionName, TierOverride>>>({});
  const [error, setError] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  // The server's defaults fill the form once they arrive.
  useEffect(() => {
    let cancelled = false;
    api.system
      .resources()
      .then((r) => {
        if (cancelled) return;
        setResources(r);
        setStorage(r.persistent_available ? (r.defaults.storage_mode as StorageMode) : "InMemory");
        setMemoryMb(String(Math.round(r.defaults.memory_limit_bytes / MB)));
        setWal(r.defaults.wal_enabled);
        setDurability((r.defaults.wal_durability as Durability) ?? "batch");
        setBackwardEdges(r.defaults.backward_edges);
      })
      .catch((err: unknown) => {
        // Without the server's limits the form keeps its own defaults, says so, and the server still checks the request.
        if (!cancelled) setResourcesError(errorMessage(err));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const types = resources ? TYPES.filter((t) => resources.available_types.includes(t.value)) : TYPES.slice(0, 2);
  const needsSchema = SCHEMA_TYPES.has(type);
  const memory = Number(memoryMb);
  const memoryValid = memoryMb.trim() === "" || (Number.isInteger(memory) && memory >= MIN_MEMORY_MB);
  const canCreate = name.trim() !== "" && (!needsSchema || schemaFile !== null) && memoryValid && !submitting;

  const submit = async () => {
    if (!canCreate) return;
    setError(null);
    setSubmitting(true);
    try {
      const trimmed = name.trim();
      await api.db.create({
        name: trimmed,
        database_type: type,
        storage_mode: storage,
        options: {
          memory_limit_bytes: memoryMb.trim() === "" ? undefined : memory * MB,
          wal_enabled: wal,
          wal_durability: wal ? durability : undefined,
          backward_edges: backwardEdges,
          section_tiers: storage === "Persistent" && Object.keys(tiers).length > 0 ? tiers : undefined,
        },
        schema_file: needsSchema && schemaFile ? await base64(schemaFile) : undefined,
        schema_filename: needsSchema && schemaFile ? schemaFile.name : undefined,
      });
      onCreated(trimmed);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSubmitting(false);
    }
  };

  const setTier = (section: SectionName, tier: TierOverride) =>
    setTiers((prev) => {
      const next = { ...prev };
      if (tier === "auto") delete next[section];
      else next[section] = tier;
      return next;
    });

  const persistentOff = resources !== null && !resources.persistent_available;
  return (
    <Dialog
      open
      onClose={onClose}
      title="New database"
      onSubmit={() => void submit()}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button type="submit" variant="primary" disabled={!canCreate}>
            {submitting ? "Creating…" : "Create database"}
          </Button>
        </>
      }
    >
      <div className="gu-panel-form">
        <Field label="Name">
          <TextInput value={name} onChange={setName} placeholder="my-graph" autoComplete="off" spellCheck={false} />
        </Field>
        {resourcesError ? (
          <p className="st-error" role="alert">
            The server's options did not load ({resourcesError}), so only LPG and RDF in memory are offered.
          </p>
        ) : null}

        <Fold title="More options" className="st-more">
          <div className="gu-panel-form st-more-body">
            <FieldSet legend="Graph model">
              <Field label="Type">
                <Select options={types} value={type} onChange={(next) => setType(next as DatabaseType)} />
              </Field>
              {needsSchema ? (
                <Field label="Schema file" hint="This type needs its schema. The database is created with it loaded.">
                  <FileInput
                    value={schemaFile}
                    onChange={setSchemaFile}
                    accept={type === "JsonSchema" ? ".json" : ".ttl,.owl,.rdf,.xml,.nt,.n3,.jsonld"}
                  />
                </Field>
              ) : null}
            </FieldSet>

            <FieldSet legend="Storage">
              <Field
                label="Mode"
                hint={persistentOff ? "This server runs without a data directory, so databases live in memory." : undefined}
              >
                <Select
                  options={MODES}
                  value={storage}
                  disabled={persistentOff}
                  onChange={(value) => {
                    const next = value as StorageMode;
                    setStorage(next);
                    // A persistent database starts with its write-ahead log on.
                    if (next === "Persistent") setWal(true);
                  }}
                />
              </Field>
              <Field
                label="Memory limit (MB)"
                hint={[
                  `At least ${MIN_MEMORY_MB} MB.`,
                  resources ? `${bytesText(resources.available_memory_bytes)} available on the server.` : null,
                  storage === "Persistent" ? "Past the limit, sections spill to disk." : null,
                ]
                  .filter(Boolean)
                  .join(" ")}
                error={memoryValid ? undefined : `A whole number of MB, from ${MIN_MEMORY_MB}.`}
              >
                <NumberInput value={memoryMb} onChange={setMemoryMb} min={MIN_MEMORY_MB} step={64} />
              </Field>
              {storage === "Persistent" ? (
                <FieldSet legend="Section tiers" hint="Where each section lives; Automatic follows the memory limit.">
                  <div className="st-tiers">
                    {SECTIONS.map((section) => (
                      <Select
                        key={section}
                        label={<span className="gu-mono">{section}</span>}
                        options={tierOptions(section)}
                        value={tiers[section] ?? "auto"}
                        onChange={(tier) => setTier(section, tier as TierOverride)}
                      />
                    ))}
                  </div>
                </FieldSet>
              ) : null}
            </FieldSet>

            <FieldSet legend="Durability">
              <Checkbox label="Write-ahead log" checked={wal} onChange={setWal} />
              {wal ? (
                <Field label="Commit durability">
                  <Select options={DURABILITY} value={durability} onChange={(next) => setDurability(next as Durability)} />
                </Field>
              ) : null}
            </FieldSet>

            <FieldSet legend="Traversal">
              <Checkbox
                label="Backward edges"
                hint="Incoming relationships are found as fast as outgoing ones, for more memory."
                checked={backwardEdges}
                onChange={setBackwardEdges}
              />
            </FieldSet>
          </div>
        </Fold>

        {error ? (
          <p className="st-error" role="alert">
            {error}
          </p>
        ) : null}
      </div>
    </Dialog>
  );
}
