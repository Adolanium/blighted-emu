// SPDX-License-Identifier: AGPL-3.0-or-later
// The parts of the Issues page: the tabs, the coverage list (one row per message type and side)
// and the record-next list. Coverage loads the first time its tab opens.

import { ALL, classTotals, firstFilter, shortName, classWord, judgeWord, ourText, rowsIn, sideWord, sourceLines } from '/web/coverage-model.js';

const COVERAGE_URL = '/api/coverage';
/** The most rows drawn at once; a filter shows the rest. */
const ROWS_DRAWN = 400;
const COLUMNS = Object.freeze(['Type', 'Side', 'Retail recordings', 'Our server', 'State', 'Proof']);

const tabs = [...document.querySelectorAll('[data-part]')];
const bodies = [...document.querySelectorAll('[data-part-body]')];
const elements = {
  filter: document.getElementById('coverage-filter'),
  source: document.getElementById('coverage-source'),
  table: document.getElementById('coverage-table'),
  next: document.getElementById('next-list'),
};
/** The coverage view, once loaded. */
let view = null;
/** True once the first load started. */
let loadStarted = false;

function cell(row, text) {
  const td = document.createElement('td');
  td.textContent = text;
  row.append(td);
}

function drawRows() {
  const shown = rowsIn(view.rows, elements.filter.value);
  const head = document.createElement('tr');
  for (const name of COLUMNS) {
    const th = document.createElement('th');
    th.textContent = name;
    head.append(th);
  }
  const lines = shown.slice(0, ROWS_DRAWN).map((row) => {
    const line = document.createElement('tr');
    cell(line, `${row.index} ${shortName(row.name)}`);
    line.firstChild.title = row.name ?? '';
    cell(line, sideWord(row.side));
    cell(line, String(row.sessions));
    cell(line, ourText(row));
    cell(line, classWord(row.class));
    cell(line, judgeWord(row.judge));
    return line;
  });
  elements.table.replaceChildren(head, ...lines);
  if (shown.length === 0) {
    const empty = document.createElement('tr');
    cell(empty, 'No type is in this state. Pick another state above.');
    elements.table.append(empty);
  } else if (shown.length > ROWS_DRAWN) {
    const more = document.createElement('tr');
    cell(more, `Showing ${ROWS_DRAWN} of ${shown.length}. Pick one state above to see the rest.`);
    elements.table.append(more);
  }
}

function drawNext() {
  if (view.next.length === 0) {
    const empty = document.createElement('li');
    empty.className = 'empty';
    empty.textContent = 'Every type has enough retail recordings. Nothing to record now.';
    elements.next.replaceChildren(empty);
    return;
  }
  elements.next.replaceChildren(...view.next.map((step) => {
    const item = document.createElement('li');
    const title = document.createElement('b');
    title.textContent = `${step.index} ${shortName(step.name)} · ${sideWord(step.side)} · ${step.sessions} recordings now`;
    const text = document.createElement('p');
    text.className = 'issue-text';
    text.textContent = step.steps;
    item.append(title, text);
    return item;
  }));
}

function lines(texts) {
  return texts.map((text) => {
    const item = document.createElement('li');
    item.textContent = text;
    return item;
  });
}

async function load() {
  const response = await fetch(COVERAGE_URL);
  if (!response.ok) {
    elements.source.replaceChildren(...lines([`The coverage did not load: ${response.status}. Reload the page.`]));
    return;
  }
  view = await response.json();
  if (!view.available) {
    elements.source.replaceChildren(...lines([view.next_step]));
    elements.next.replaceChildren(...lines([view.next_step]));
    elements.table.replaceChildren();
    return;
  }
  elements.source.replaceChildren(...lines(sourceLines(view, Date.now())));
  const totals = classTotals(view.rows);
  elements.filter.replaceChildren(
    ...totals.map(({ name, word, count }) => new Option(`${word} (${count})`, name)),
    new Option(`All (${view.rows.length})`, ALL),
  );
  elements.filter.value = firstFilter(totals);
  drawRows();
  drawNext();
}

function open(part) {
  for (const tab of tabs) {
    tab.classList.toggle('active', tab.dataset.part === part);
  }
  for (const body of bodies) {
    body.hidden = body.dataset.partBody !== part;
  }
  if (part !== 'issues' && !loadStarted) {
    loadStarted = true;
    load();
  }
}

for (const tab of tabs) {
  tab.addEventListener('click', () => open(tab.dataset.part));
}
elements.filter.addEventListener('change', drawRows);
