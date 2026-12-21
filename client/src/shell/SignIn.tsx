import { useState, type FormEvent } from "react";
import { Button, Field, Page, TextInput } from "@grafeo-db/ui";
import { useServer } from "../context/ServerContext";
import { errorMessage } from "../pages/common";

/**
 * The sign-in of a server that takes API tokens and no Basic login: the token is checked with the server, then kept
 * for this browser tab's session.
 */
export default function SignIn() {
  const { signIn, tokenSignIn } = useServer();
  const [token, setToken] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const value = token.trim();
    if (!value || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (!(await signIn(value))) setError("The server did not accept this token.");
    } catch (err) {
      setError(`The token could not be checked: ${errorMessage(err)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Page title="Sign in" meta={`${window.location.host} takes an API token.`}>
      <form className="gu-panel-form st-signin" onSubmit={(event) => void submit(event)}>
        {tokenSignIn.expired ? (
          <p className="st-hint" role="status">
            The server no longer takes the token this tab signed in with.
          </p>
        ) : null}
        <Field
          label="API token"
          hint="The server's --auth-token, or a token made under API tokens. Kept in this browser tab until it closes or Sign out."
          error={error ?? undefined}
        >
          <TextInput type="password" value={token} onChange={setToken} autoComplete="off" spellCheck={false} autoFocus />
        </Field>
        <div className="gu-panel-actions">
          <Button type="submit" variant="primary" disabled={!token.trim() || busy}>
            {busy ? "Signing in…" : "Sign in"}
          </Button>
        </div>
      </form>
    </Page>
  );
}
