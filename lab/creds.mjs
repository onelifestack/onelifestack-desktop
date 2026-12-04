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

/** The target names in `cmdkey /list` output: the `...:target=<name>` part, which Windows doesn't translate (the
 * "Target:" label before it is in the display language). */
export function namesIn(listing) {
  const names = [];
  for (const line of listing.split(/\r?\n/)) {
    const t = line.match(/:target=(.+?)\s*$/);
    if (t) names.push(t[1]);
  }
  return names;
}

/** This user's credential target names starting with `prefix`. Throws when cmdkey fails: "none" and "couldn't look"
 * must never be confused (a guard that saw none would take the owner's own settings for new ones). */
export function credentialsUnder(prefix) {
  return namesIn(execFileSync("cmdkey", ["/list"], { encoding: "utf8" })).filter((n) => n.startsWith(prefix));
}

/** Whether this target is there (false when cmdkey fails). */
export function credentialThere(target) {
  try {
    return credentialsUnder(target).includes(target);
  } catch {
    return false;
  }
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

/** Deletes every target under `prefix` (never the app's own); returns what is left, or null when cmdkey couldn't list. */
export function deleteUnder(prefix) {
  if (!prefix || prefix.toLowerCase().startsWith(OWN_PREFIX)) throw new Error(`not deleting under ${prefix}: the owner's`);
  try {
    for (const t of credentialsUnder(prefix)) deleteCredential(t);
    return credentialsUnder(prefix);
  } catch {
    return null;
  }
}

/** Notes the app's own settings now; the returned function deletes any that appeared since and says which. Either
 * listing failing: nothing is deleted, and it answers null (not checked). Only new names count: cmdkey can't read a
 * value, so a setting that was there and changed is not seen. */
export function guardOwnSettings() {
  const settings = `${OWN_PREFIX}settings/`;
  let before;
  try {
    before = new Set(credentialsUnder(settings));
  } catch {
    return () => null;
  }
  return () => {
    let created;
    try {
      created = credentialsUnder(settings).filter((t) => !before.has(t));
    } catch {
      return null;
    }
    for (const t of created) deleteCredential(t);
    return created;
  };
}

/** The window check's lines for both (ok: true, false, or null for not checked). */
export function cleanupResults(left, created) {
  return [
    [`the lab's Credential Manager targets (${LAB_PREFIX}*) are deleted`, left === null ? null : left.length === 0, left === null ? "cmdkey couldn't list" : left.join(", ")],
    [
      "no build in this run stored one of the owner's settings",
      created === null ? null : created.length === 0,
      created === null ? "cmdkey couldn't list" : created.length ? `${created.join(", ")} appeared in this run: deleted again` : "",
    ],
  ];
}
