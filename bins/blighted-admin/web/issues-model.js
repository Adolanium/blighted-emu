// SPDX-License-Identifier: AGPL-3.0-or-later
// The pure parts of the Issues page: plain status words, the filter, the form body and the
// empty-list text that names the next step.

/** Each status of the server (`IssueStatus`) with its plain word, in working order. */
export const STATUSES = Object.freeze([
  ['new', 'New'],
  ['confirmed', 'Seen again'],
  ['fixing', 'Being fixed'],
  ['fixed', 'Fixed'],
  ['wont_fix', 'Not a bug'],
]);
/** The filter value that shows every issue. */
export const ALL = 'all';
/** The filter value that shows the issues that still need work. */
export const OPEN = 'open';
const DONE_STATUSES = Object.freeze(['fixed', 'wont_fix']);

/** The plain word of `status`. */
export function statusWord(status) {
  return STATUSES.find(([value]) => value === status)?.[1] ?? status;
}

/** The issues of `issues` that the filter `filter` (a status, ALL or OPEN) shows. */
export function issuesIn(issues, filter) {
  if (filter === ALL) {
    return issues;
  }
  if (filter === OPEN) {
    return issues.filter((issue) => !DONE_STATUSES.includes(issue.status));
  }
  return issues.filter((issue) => issue.status === filter);
}

/** The links of a text box: one per line or space, blanks left out. */
export function linksOf(text) {
  return String(text).split(/\s+/).filter((link) => link !== '');
}

/** The body of a new issue or a change; `issue` is the stored issue a change starts from. */
export function issueBody({ title, body = '', status = 'new', takenBy = null, links = [] }) {
  return { title: title.trim(), body: body.trim(), status, taken_by: takenBy, links };
}

/** The body that changes only the status of `issue`. */
export function withStatus(issue, status) {
  return issueBody({ title: issue.title, body: issue.body, status, takenBy: issue.taken_by, links: issue.links });
}

/** The body that gives `issue` to `name` (and marks it being fixed when it was new or seen). */
export function takenBy(issue, name) {
  const status = ['new', 'confirmed'].includes(issue.status) ? 'fixing' : issue.status;
  return issueBody({ title: issue.title, body: issue.body, status, takenBy: name, links: issue.links });
}

/** Where an imported issue came from, or ''. */
export function sourceText(issue) {
  return issue.source ? `from ${issue.source.name} ${issue.source.id}` : '';
}

/** The text of an empty list: what is wrong and what to do next. */
export function emptyText(view, filter) {
  if (!view.available) {
    return 'This site has no database for issues. Set [access] global_database in the admin config, then restart the admin site.';
  }
  if (view.issues.length === 0) {
    return view.import_source
      ? `No issues yet. Write one on the left, or import the ${view.import_source} list.`
      : 'No issues yet. Write one on the left.';
  }
  return filter === OPEN
    ? 'Nothing left to fix. Pick All to see the fixed ones.'
    : 'No issue has this status. Pick All to see every issue.';
}
