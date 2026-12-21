import { useState } from "react";
import { Button, Dialog, Field, Select, TextInput } from "@grafeo-db/ui";
import { fmt } from "../shell/format";

const LABEL = /^[A-Za-z0-9_-]{1,32}$/;

type BackupDialogProps = {
  open: boolean;
  database: string;
  epoch: number | undefined;
  busy: boolean;
  error: string | null;
  onClose(): void;
  onBackup(label: string | undefined): void;
};

/** Back up now: a full snapshot, with an optional label. Its form starts empty each time it opens. */
export function BackupDialog(props: BackupDialogProps) {
  return props.open ? <OpenBackupDialog {...props} /> : null;
}

function OpenBackupDialog({
  database,
  epoch,
  busy,
  error,
  onClose,
  onBackup,
}: BackupDialogProps) {
  const [label, setLabel] = useState("");
  const valid = label === "" || LABEL.test(label);
  const submit = () => {
    if (valid && !busy) onBackup(label === "" ? undefined : label);
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={`Back up ${database}`}
      onSubmit={submit}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button type="submit" variant="primary" disabled={!valid || busy}>
            {busy ? "Backing up…" : "Back up now"}
          </Button>
        </>
      }
    >
      <p className="gu-dialog-text">
        Takes a full snapshot of <strong>{database}</strong>
        {epoch !== undefined ? (
          <>
            {" "}
            at epoch <strong className="st-num">{fmt(epoch)}</strong>
          </>
        ) : null}
        .
      </p>
      <Field
        label="Label (optional)"
        hint="Letters, digits, - and _, up to 32 characters. Without a label the backup gets the next number."
        error={valid ? undefined : "Letters, digits, - and _ only."}
      >
        <TextInput
          value={label}
          onChange={setLabel}
          placeholder="pre-migration"
          maxLength={32}
          autoComplete="off"
          spellCheck={false}
        />
      </Field>
      {error ? (
        <p className="st-error" role="alert">
          {error}
        </p>
      ) : null}
    </Dialog>
  );
}

type RestoreDialogProps = {
  open: boolean;
  backupName: string;
  databases: string[];
  defaultTarget: string;
  busy: boolean;
  error: string | null;
  onClose(): void;
  onRestore(target: string): void;
};

/** Restore from a backup into a database of choice (the backup's own by default). */
export function RestoreDialog(props: RestoreDialogProps) {
  return props.open ? <OpenRestoreDialog {...props} /> : null;
}

function OpenRestoreDialog({
  backupName,
  databases,
  defaultTarget,
  busy,
  error,
  onClose,
  onRestore,
}: RestoreDialogProps) {
  const [target, setTarget] = useState(defaultTarget);
  return (
    <Dialog
      open
      onClose={onClose}
      title={`Restore from ${backupName}`}
      onSubmit={() => {
        if (!busy) onRestore(target);
      }}
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button type="submit" variant="danger" disabled={busy}>
            {busy ? "Restoring…" : "Restore"}
          </Button>
        </>
      }
    >
      <p className="gu-dialog-text">
        Replaces the data in the target database with this snapshot. A safety backup of the target is taken first.
      </p>
      <Field label="Target database">
        <Select options={databases.map((name) => ({ value: name, label: name }))} value={target} onChange={setTarget} />
      </Field>
      {error ? (
        <p className="st-error" role="alert">
          {error}
        </p>
      ) : null}
    </Dialog>
  );
}
