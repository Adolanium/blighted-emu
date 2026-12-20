// SPDX-License-Identifier: AGPL-3.0-or-later
// The Issues page: the issue list of the global database, a new issue, a status change, "Take
// it", and the imports this site has (the outside list of [issues], one GitHub issue).

import { ALL, OPEN, STATUSES, emptyText, issueBody, issuesIn, linksOf, sourceText, statusWord, takenBy, withStatus } from '/web/issues-model.js';

const ISSUES_URL = '/api/issues';
const IMPORT_URL = '/api/issues/import';
const GITHUB_URL = '/api/issues/github';
const ME_URL = '/api/auth/me';
const ADMIN_HEADERS = Object.freeze({ 'X-Blighted-Admin': '1', 'Content-Type': 'application/json' });

const elements = {
  status: document.getElementById('status'),
  add: document.getElementById('add'),
  addPanel: document.getElementById('add-panel'),
  importPanel: document.getElementById('import-panel'),
  outside: document.getElementById('outside-import'),
  importOutside: document.getElementById('import-outside'),
  github: document.getElementById('github-import'),
  filter: document.getElementById('filter'),
  issues: document.getElementById('issues'),
};
/** The last list view of the server. */
let view = { available: true, issues: [] };
/** Who is logged in: the name "Take it" writes. */
let me = 'local';

function say(text, isError = false) {
  elements.status.classList.toggle('error', isError);
  elements.status.textContent = text;
}

/** Sends `body` to `url` with `method`; shows the new list, or says why it failed. */
async function send(url, method, body) {
  const response = await fetch(url, { method, headers: ADMIN_HEADERS, body: body === undefined ? undefined : JSON.stringify(body) });
  if (!response.ok) {
    say(`Not done: ${await response.text()}`, true);
    return false;
  }
  show(await response.json());
  return true;
}

function issueRow(issue) {
  const item = document.createElement('li');
  item.className = 'issue';
  const head = document.createElement('div');
  head.className = 'gm';
  const title = document.createElement('b');
  title.textContent = `#${issue.id} ${issue.title}`;
  const status = document.createElement('select');
  status.setAttribute('aria-label', `status of issue ${issue.id}`);
  status.replaceChildren(...STATUSES.map(([value, word]) => new Option(word, value, false, value === issue.status)));
  status.addEventListener('change', () => send(`${ISSUES_URL}/${issue.id}`, 'PUT', withStatus(issue, status.value))
    .then((done) => done && say(`#${issue.id} is now ${statusWord(status.value)}.`)));
  const who = document.createElement('span');
  who.className = 'muted';
  who.textContent = issue.taken_by ? `taken by ${issue.taken_by}` : 'nobody has it';
  head.append(title, status, who);
  if (issue.taken_by !== me) {
    const take = document.createElement('button');
    take.type = 'button';
    take.textContent = 'Take it';
    take.addEventListener('click', () => send(`${ISSUES_URL}/${issue.id}`, 'PUT', takenBy(issue, me))
      .then((done) => done && say(`You have #${issue.id}.`)));
    head.append(take);
  }
  const from = sourceText(issue);
  if (from) {
    const tag = document.createElement('span');
    tag.className = 'tag';
    tag.textContent = from;
    head.append(tag);
  }
  item.append(head);
  if (issue.body) {
    const text = document.createElement('p');
    text.className = 'issue-text';
    text.textContent = issue.body;
    item.append(text);
  }
  for (const link of issue.links) {
    const anchor = document.createElement('a');
    anchor.href = link;
    anchor.textContent = link;
    anchor.rel = 'noopener noreferrer';
    anchor.target = '_blank';
    item.append(anchor);
  }
  return item;
}

function draw() {
  const shown = issuesIn(view.issues, elements.filter.value);
  if (shown.length === 0) {
    const empty = document.createElement('li');
    empty.className = 'empty';
    empty.textContent = emptyText(view, elements.filter.value);
    elements.issues.replaceChildren(empty);
    return;
  }
  elements.issues.replaceChildren(...shown.map(issueRow));
}

function show(next) {
  view = next;
  elements.addPanel.hidden = !view.available;
  elements.outside.hidden = !view.import_source;
  elements.importOutside.textContent = `Import the ${view.import_source ?? ''} list`;
  elements.github.hidden = !view.github;
  elements.importPanel.hidden = !view.import_source && !view.github;
  draw();
}

elements.filter.replaceChildren(
  new Option('Still to fix', OPEN),
  new Option('All', ALL),
  ...STATUSES.map(([value, word]) => new Option(word, value)),
);
elements.filter.addEventListener('change', draw);
elements.add.addEventListener('submit', (event) => {
  event.preventDefault();
  const fields = elements.add.elements;
  if (fields.title.value.trim() === '') {
    say('Write what is wrong first.', true);
    return;
  }
  const body = issueBody({ title: fields.title.value, body: fields.body.value, links: linksOf(fields.links.value) });
  send(ISSUES_URL, 'POST', body).then((done) => {
    if (done) {
      elements.add.reset();
      say('Added.');
    }
  });
});
elements.importOutside.addEventListener('click', () => {
  say('Importing.');
  send(IMPORT_URL, 'POST').then((done) => done && say(`Imported the ${view.import_source} list.`));
});
elements.github.addEventListener('submit', (event) => {
  event.preventDefault();
  send(GITHUB_URL, 'POST', { url: elements.github.elements.url.value.trim() }).then((done) => {
    if (done) {
      elements.github.reset();
      say('Imported.');
    }
  });
});

const meResponse = await fetch(ME_URL);
if (meResponse.ok) {
  me = (await meResponse.json()).actor.username;
}
const listResponse = await fetch(ISSUES_URL);
if (listResponse.ok) {
  show(await listResponse.json());
} else {
  say(`The issue list did not load: ${listResponse.status}`, true);
}
