// SPDX-License-Identifier: AGPL-3.0-or-later
// The pure parts of the coverage and record-next lists: plain words for each class, side and
// judge mark, the filter, the class totals and the line that says where the numbers came from.

/** Each class of the server (`coverage::Class`) with its plain words, worst first. */
export const CLASSES = Object.freeze([
  ['missing_code', 'Retail has it, our server does not'],
  ['done_without_proof', 'Works, not proven'],
  ['missing_capture', 'No retail recording'],
  ['server_not_read', 'Our side not read'],
  ['done', 'Works and proven'],
]);
/** The filter value that shows every row. */
export const ALL = 'all';
const SIDES = Object.freeze({ client: 'From the client', server: 'From the server', unknown: 'Side not known' });
const JUDGES = Object.freeze({ passed: 'Passed', failed: 'Failed', not_judged: 'Not judged' });
const MS_PER_MINUTE = 60_000;
const MINUTES_PER_HOUR = 60;

/** The plain words of class `value`. */
export function classWord(value) {
  return CLASSES.find(([name]) => name === value)?.[1] ?? value;
}

/** The last part of the class name `name` (after its namespaces), or ''. */
export function shortName(name) {
  return (name ?? '').split('::').pop();
}

/** The plain words of side `side`. */
export function sideWord(side) {
  return SIDES[side] ?? side;
}

/** The plain words of judge mark `judge`. */
export function judgeWord(judge) {
  return JUDGES[judge] ?? judge;
}

/** The rows of `rows` the filter shows (a class or ALL). */
export function rowsIn(rows, filter) {
  return filter === ALL ? rows : rows.filter((row) => row.class === filter);
}

/** Rows per class, in CLASSES order. */
export function classTotals(rows) {
  return CLASSES.map(([name, word]) => ({ name, word, count: rows.filter((row) => row.class === name).length }));
}

/** The filter the list opens on: the worst class that has rows, else ALL. */
export function firstFilter(totals) {
  return totals.find((total) => total.count > 0)?.name ?? ALL;
}

/** What our server did with the type of `row`, in plain words. */
export function ourText(row) {
  if (row.side === 'server') {
    return `${row.sent} sent`;
  }
  const parts = [`${row.handled} handled`];
  if (row.ignored > 0) {
    parts.push(`${row.ignored} dropped`);
  }
  if (row.unread > 0) {
    parts.push(`${row.unread} did not read`);
  }
  return parts.join(', ');
}

/** How long ago `sinceMs` was at `nowMs`: "45 min" or "3 h 5 min". */
export function agoText(sinceMs, nowMs) {
  const minutes = Math.max(0, Math.floor((nowMs - sinceMs) / MS_PER_MINUTE));
  const hours = Math.floor(minutes / MINUTES_PER_HOUR);
  return hours > 0 ? `${hours} h ${minutes % MINUTES_PER_HOUR} min` : `${minutes} min`;
}

/** `n` and `noun`, with an s when `n` is not one. */
function count(n, noun) {
  return `${n} ${noun}${n === 1 ? '' : 's'}`;
}

/** Where the numbers came from: the retail ledgers, our sims since when, and the judge runs. */
export function sourceLines(view, nowMs) {
  const lines = [`Retail: ${view.ledgers} recordings.`];
  lines.push(view.pages.length === 0
    ? 'Our server: no sim shows its message counts. Start the sims of this version; they count from their start.'
    : `Our server: ${count(view.pages.length, 'sim')} (${view.pages.join(', ')}), counting for ${agoText(view.since_unix_ms, nowMs)}, since their last start.`);
  lines.push(view.judge_runs_set
    ? `Proof: ${count(view.judge_runs, 'retail-bot run')} read. A row in no run is "Not judged".`
    : 'Proof: no retail-bot runs folder is set, so every row is "Not judged". Set [coverage] judge_runs in the admin config.');
  return lines;
}

/** The captures page address that opens a pin's recording at its time. */
export function replayUrl(session, atMs) {
  const query = new URLSearchParams({ session, at: String(atMs) });
  return `/web/captures.html?${query}`;
}

/** The line of the spots while they are read, or once read. */
export function spotsLine(spots) {
  if (!spots.ready) {
    return `Finding where retail saw each type: ${spots.read.toLocaleString()} of ${spots.total.toLocaleString()} recordings read. This runs once for each capture index.`;
  }
  const failed = spots.failed > 0 ? ` ${spots.failed} could not be read.` : '';
  return `Spots from ${(spots.total - spots.failed).toLocaleString()} retail recordings.${failed}`;
}

/** The map of `maps` shown first: the one with the most spots. */
export function firstMap(maps) {
  return maps.reduce((best, map) => (best === null || map.count > best.count ? map : best), null);
}

/** What the map `shown` of one type's spots `view` says under it. */
export function pinsLine(view, shown) {
  if (!view.spots.ready) return spotsLine(view.spots);
  if (!shown) {
    return 'No retail recording has this type with a player place. Record it where its name points to.';
  }
  const click = 'Click a pin to open its recording at that time.';
  const spots = `${shown.count.toLocaleString()} spot${shown.count === 1 ? '' : 's'}`;
  if (shown.level === null) {
    const unknown = shown.pins.filter((pin) => !pin.known).length;
    const grey = unknown > 0 ? ` ${unknown} grey: map not found.` : '';
    return `${spots} in the open world.${grey} ${click}`;
  }
  return `${spots} in ${shown.name}, on its floor plan (lighter is higher). ${click}`;
}

/** How the maps of the spots `view` were found, for a tooltip. */
export function foundText(view) {
  if (!view.guessed) return 'The map of each spot is the one the recording named last.';
  return `The map of each spot is the one the recording named last. ${view.guessed.toLocaleString()} recordings started after their last map change: their map came from the ground under the player.`;
}

/** One place near which retail saw a type. */
export function nearText(place) {
  return `${place.name} (${place.region}): ${place.count}`;
}

/** The button of one map where retail saw a type. */
export function mapButtonText(map) {
  return `${map.name} · ${map.count}`;
}
