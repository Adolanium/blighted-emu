// SPDX-License-Identifier: AGPL-3.0-or-later
// The Settings page: the folders the site reads, and a picker that lists only the folders the
// server allows. The server checks every path again; this page only shows what it says.

import { FOLDER_KINDS, browseText, canUse, emptyListText, kindName, kindUse, pickedText, usedText } from '/web/settings-model.js';

const FOLDERS_URL = '/api/settings/folders';
const BROWSE_URL = '/api/settings/browse';
const ADMIN_HEADERS = Object.freeze({ 'X-Blighted-Admin': '1', 'Content-Type': 'application/json' });

const $ = (id) => document.getElementById(id);
/** The folders view of the server, and the picker's kind and folder. */
const page = { view: null, kind: null, browse: null };

function say(text, isError = false) {
  $('status').classList.toggle('error', isError);
  $('status').textContent = text;
}

function timeText(ms) {
  return new Date(ms).toLocaleString();
}

async function answerOf(response) {
  if (!response.ok) throw new Error(await response.text() || `${response.status}`);
  return response.json();
}

function folderCard(folder) {
  const card = document.createElement('section');
  card.className = 'game-panel folder-card';
  card.setAttribute('aria-label', kindName(folder.kind));
  const title = document.createElement('h2');
  title.textContent = kindName(folder.kind);
  const use = document.createElement('p');
  use.className = 'muted';
  use.textContent = kindUse(folder.kind);
  const path = document.createElement('code');
  path.className = 'folder-path';
  path.textContent = folder.path ?? 'none';
  const holds = document.createElement('p');
  holds.className = folder.holds?.usable ? 'folder-holds usable' : 'folder-holds';
  holds.textContent = usedText(folder);
  const picked = document.createElement('p');
  picked.className = 'muted';
  picked.textContent = pickedText(folder, timeText);
  const pick = document.createElement('button');
  pick.type = 'button';
  pick.textContent = 'Pick a folder';
  pick.disabled = !page.view.picker_on;
  pick.addEventListener('click', () => openPicker(folder.kind, null));
  card.append(title, use, path, holds, picked, pick);
  return card;
}

function show(view) {
  page.view = view;
  $('next-step').hidden = !view.next_step;
  $('next-step').textContent = view.next_step ?? '';
  const byKind = new Map(view.folders.map((folder) => [folder.kind, folder]));
  $('folders').replaceChildren(...FOLDER_KINDS.map(([kind]) => folderCard(byKind.get(kind) ?? { kind, path: null })));
}

function folderRow(folder) {
  const item = document.createElement('li');
  const open = document.createElement('button');
  open.type = 'button';
  open.className = 'folder-open';
  open.textContent = folder.name;
  open.title = folder.path;
  open.addEventListener('click', () => openPicker(page.kind, folder.path));
  const holds = document.createElement('span');
  holds.className = folder.holds.usable ? 'folder-holds usable' : 'folder-holds';
  holds.textContent = folder.holds.text;
  item.append(open, holds);
  return item;
}

function showBrowse(browse) {
  page.browse = browse;
  $('picker-path').textContent = browse.path ?? 'Allowed folders';
  $('picker-holds').textContent = browseText(browse);
  $('picker-holds').classList.toggle('usable', canUse(browse));
  $('picker-up').disabled = !browse.path;
  $('picker-use').disabled = !canUse(browse) || !page.view?.can_save;
  $('picker-use').title = page.view?.can_save ? '' : (page.view?.next_step ?? '');
  const rows = browse.folders.map(folderRow);
  if (rows.length === 0) {
    const empty = document.createElement('li');
    empty.className = 'empty';
    empty.textContent = emptyListText(browse);
    rows.push(empty);
  }
  $('picker-list').replaceChildren(...rows);
}

async function openPicker(kind, path) {
  page.kind = kind;
  $('picker').hidden = false;
  $('picker-title').textContent = `Pick the ${kindName(kind).toLowerCase()}`;
  $('picker-holds').textContent = 'Reading the folder.';
  const query = new URLSearchParams({ kind });
  if (path) query.set('path', path);
  try {
    showBrowse(await answerOf(await fetch(`${BROWSE_URL}?${query}`, { headers: ADMIN_HEADERS })));
    say('');
  } catch (error) {
    say(`Not opened: ${error.message}`, true);
  }
}

function goUp() {
  const browse = page.browse;
  if (!browse?.path) return;
  openPicker(page.kind, browse.parent);
}

async function useFolder() {
  const browse = page.browse;
  if (!canUse(browse)) return;
  $('picker-use').disabled = true;
  say('Saving the folder and reading it.');
  try {
    const view = await answerOf(await fetch(FOLDERS_URL, {
      method: 'POST',
      headers: ADMIN_HEADERS,
      body: JSON.stringify({ kind: page.kind, path: browse.path }),
    }));
    show(view);
    $('picker').hidden = true;
    say(`${kindName(page.kind)} is now ${browse.path}.`);
  } catch (error) {
    $('picker-use').disabled = false;
    say(`Not saved: ${error.message}`, true);
  }
}

async function start() {
  $('picker-up').addEventListener('click', goUp);
  $('picker-use').addEventListener('click', useFolder);
  $('picker-close').addEventListener('click', () => { $('picker').hidden = true; });
  try {
    show(await answerOf(await fetch(FOLDERS_URL, { headers: ADMIN_HEADERS })));
  } catch (error) {
    $('folders').replaceChildren(Object.assign(document.createElement('p'), {
      className: 'muted',
      textContent: `The folders cannot be read: ${error.message}`,
    }));
  }
}

start();
