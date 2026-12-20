// SPDX-License-Identifier: AGPL-3.0-or-later
// What the Settings page says: the name of each folder, what it holds, and when a folder can be
// used. Pure functions, so the page and the tests share them.

/** Each folder the site reads: its kind, its name and what it is for. */
export const FOLDER_KINDS = Object.freeze([
  ['captures', 'Captures folder', 'The retail recordings (ledger.bin files) for the Captures page, Coverage and Record next.'],
  ['judge_runs', 'Retail-bot results folder', 'The run folders that retail-bot run --out writes, for the judge column of Coverage.'],
]);

/** The name of folder kind `kind`. */
export function kindName(kind) {
  return FOLDER_KINDS.find(([value]) => value === kind)?.[1] ?? kind;
}

/** What the folder kind `kind` is for. */
export function kindUse(kind) {
  return FOLDER_KINDS.find(([value]) => value === kind)?.[2] ?? '';
}

/** The line under a folder the site uses: what it holds, or the next step. */
export function usedText(folder) {
  if (!folder.path) return 'None is set. Pick a folder.';
  if (!folder.holds) return 'This folder cannot be read now. Pick another folder.';
  return folder.holds.text;
}

/** Who picked a folder, or where it comes from. */
export function pickedText(folder, timeText) {
  if (!folder.path) return '';
  if (!folder.changed_by) return 'From the admin config.';
  return `Picked by ${folder.changed_by} at ${timeText(folder.changed_at_unix_ms)}.`;
}

/** True when the folder the picker shows can be used. */
export function canUse(browse) {
  return Boolean(browse?.path && browse.holds?.usable);
}

/** The line of the picker for what it shows. */
export function browseText(browse) {
  if (!browse.path) return 'Pick one of the allowed folders, then open the folders inside it.';
  if (browse.holds?.usable) return browse.holds.text;
  return `${browse.holds?.text ?? ''} Open a folder below, or go up.`.trim();
}

/** The text of an empty folder list. */
export function emptyListText(browse) {
  return browse.path ? 'No folders inside this one.' : 'No allowed folder exists. Fix [folders] roots in the admin config.';
}
