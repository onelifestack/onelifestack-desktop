// Credential Manager for the lab scripts, through cmdkey: target names only, never secrets (issue #19).
// The lab runs as the owner's Windows user, and Credential Manager is per user: a scratch USERPROFILE doesn't separate
// it. So a debug build in the lab keeps its targets under LAB_PREFIX (OLS_CRED_PREFIX, read by debug builds only), and
// everything under it is deleted when a script ends. A release build never reads the variable: for those,
// guardOwnSettings() notes which of the app's own settings exist, and at the end deletes any that appeared during the
// run (likely: a confirm closed by WM_CLOSE answers "Not now"). The scripts record that as a FAIL, since a build stored
// one of the owner's settings. One the owner set in their own app during a run would be deleted too: don't answer the
// app's confirm while a lab script runs.
import { execFileSync } from "node:child_process";

export const OWN_PREFIX = "com.onelifestack.desktop/";
export const LAB_PREFIX = "com.onelifestack.desktop.lab/";
/** What a lab launch adds to the app's environment. */
export const LAB_ENV = { OLS_CRED_PREFIX: LAB_PREFIX };

/** The target names in `cmdkey /list` output ("Target: LegacyGeneric:target=<name>", "Target: <name>"). */
export function namesIn(listing) {
  const names = [];
  for (const line of listing.split(/\r?\n/)) {
    const m = line.match(/^\s*Target:\s*(.+?)\s*$/);
    if (!m) continue;
    const t = m[1].match(/(?:^|:)target=(.+)$/);
    names.push(t ? t[1] : m[1]);
  }
  return names;
}

/** This user's credential target names starting with `prefix` (none when cmdkey fails). */
export function credentialsUnder(prefix) {
  try {
    return namesIn(execFileSync("cmdkey", ["/list"], { encoding: "utf8" })).filter((n) => n.startsWith(prefix));
  } catch {
    return [];
  }
}

export function credentialThere(target) {
  return credentialsUnder(target).includes(target);
}

export function deleteCredential(target) {
  for (const name of [target, `LegacyGeneric:target=${target}`]) {
    try {
      execFileSync("cmdkey", [`/delete:${name}`], { stdio: "ignore" });
    } catch {}
    if (!credentialThere(target)) return true;
  }
  return false;
}

/** Deletes every target under `prefix` (never the app's own); returns what is left. */
export function deleteUnder(prefix) {
  if (!prefix || prefix.toLowerCase().startsWith(OWN_PREFIX)) throw new Error(`not deleting under ${prefix}: the owner's`);
  for (const t of credentialsUnder(prefix)) deleteCredential(t);
  return credentialsUnder(prefix);
}

/** Notes the app's own settings now; the returned function deletes any created since and says which. */
export function guardOwnSettings() {
  const settings = `${OWN_PREFIX}settings/`;
  const before = new Set(credentialsUnder(settings));
  return () => {
    const created = credentialsUnder(settings).filter((t) => !before.has(t));
    for (const t of created) deleteCredential(t);
    return created;
  };
}
