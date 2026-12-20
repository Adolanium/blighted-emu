// SPDX-License-Identifier: AGPL-3.0-or-later
// The creatures editors: the map with the retail mobs (click one for its card), forms for new
// mobs (spawn groups), AI profiles and patrol paths, and right-click to place points. Each Save
// writes one design file through the file route.

import {
  BEHAVIOURS, CHANGED_TEXT, HTTP_CHANGED, PATH_MODES, PROFILE_NUMBERS, designPath, editHeaders, fieldsOf, groupFile, pathFile, profileFile,
  spawnPointFile,
} from './design.js';
import { WorldMap } from './map.js';
import { SIGNAL } from './palette.js';
import { boxAround, screenToWorld } from './view.js';

const FILE_URL = '/api/studio/file';
const HEIGHT_URL = '/api/world/height';
const MOB_SEARCH_URL = '/api/studio/records/mob';
/** The map point kind of a retail mob spawn. */
const MOB_SPAWNS = 'vitals';
/** Wait after the last key before the mob name search runs. */
const MOB_SEARCH_DELAY_MS = 250;
const ADMIN_HEADERS = Object.freeze({ 'X-Blighted-Admin': '1' });
const HTTP_REFUSED = 422;
/** Points are kept to a tenth of a metre, as point keys are. */
const POINT_SCALE = 10;
/** Metres around a "Go" point or a file's points when the map shows them. */
const GOTO_MARGIN_M = 60;
const PATH_COLOUR = SIGNAL.YELLOW;
const POINT_COLOUR = SIGNAL.RED;
const PROFILE = 'ai_profile';
const PATH = 'path';
const GROUP = 'spawn_group';
const SPAWN_POINT = 'spawn_point';
const WRITERS = Object.freeze({ [PROFILE]: profileFile, [PATH]: pathFile, [GROUP]: groupFile });

function tenth(value) {
  return Math.round(value * POINT_SCALE) / POINT_SCALE;
}

function fileUrl(path) {
  return `${FILE_URL}?path=${encodeURIComponent(path)}`;
}

function options(select, values) {
  select.replaceChildren(...values.map((value) => {
    const option = document.createElement('option');
    option.value = value;
    option.textContent = value;
    return option;
  }));
}

function idOptions(list, ids) {
  list.replaceChildren(...ids.map((id) => {
    const option = document.createElement('option');
    option.value = id;
    return option;
  }));
}

/**
 * Starts the editors. `info` is `/api/world/info`; `showProblems` shows design errors;
 * `onSaved` is called after a file is written or removed.
 */
export function startEditors(info, { showProblems, onSaved }) {
  const status = document.getElementById('editor-status');
  const forms = Object.fromEntries([PROFILE, PATH, GROUP].map((kind) => [kind, document.getElementById(`form-${kind}`)]));
  const tabs = [...document.querySelectorAll('[data-editor]')];
  const pointsText = document.getElementById('editor-points');
  const pointTools = [pointsText, document.getElementById('editor-undo'), document.getElementById('editor-clear')];
  const mob = {
    card: document.getElementById('mob-card'),
    title: document.getElementById('mob-title'),
    where: document.getElementById('mob-where'),
    status: document.getElementById('mob-status'),
    form: document.getElementById('mob-form'),
  };
  const numbersBox = document.getElementById('profile-numbers');
  let kind = PROFILE;
  let points = [];
  /** The path of the file the form was loaded from; null for a new file. */
  let loaded = null;
  /** The version of `loaded` this form opened or last saved. */
  let loadedVersion = null;
  /** The level of the file in the form; the map shows only `info.level`. */
  let level = info.level;
  /** The design files, for the file of a clicked mob. */
  let designFiles = [];
  /** The mob of the card: { id, level, key }, its design file (or null), and that file's version. */
  let picked = null;
  let mobSearchTimer = null;

  options(forms[PROFILE].elements.behaviour, BEHAVIOURS);
  options(forms[PATH].elements.mode, PATH_MODES);
  numbersBox.replaceChildren(...PROFILE_NUMBERS.map(({ name, whole }) => {
    const input = document.createElement('input');
    input.type = 'text';
    input.name = name;
    input.inputMode = whole ? 'numeric' : 'decimal';
    input.placeholder = name;
    input.setAttribute('aria-label', `${name} (optional)`);
    input.className = 'wide';
    return input;
  }));

  const map = new WorldMap(document.getElementById('editor-map'), info);
  map.setSpawnKinds([MOB_SPAWNS]);

  function say(text, isError = false) {
    status.classList.toggle('error', isError);
    status.textContent = text;
  }

  function drawPoints() {
    pointsText.textContent = `${points.length} points on ${level}`;
    map.setPaths(kind === PATH ? [{ key: 'edit', color: PATH_COLOUR, points }] : []);
    map.setPoints(points.map((point, index) => ({
      key: `edit-${index}`,
      x: point.x,
      y: point.y,
      color: POINT_COLOUR,
      label: String(index + 1),
    })));
  }

  function show(next) {
    kind = next;
    for (const [formKind, form] of Object.entries(forms)) {
      form.hidden = formKind !== kind;
    }
    for (const tab of tabs) {
      tab.classList.toggle('active', tab.dataset.editor === kind);
    }
    for (const tool of pointTools) {
      tool.hidden = kind === PROFILE;
    }
    drawPoints();
  }

  function clear(next) {
    forms[next].reset();
    points = [];
    loaded = null;
    level = info.level;
    show(next);
    say('New file.');
  }

  function values() {
    const elements = forms[kind].elements;
    const text = (name) => elements[name].value;
    switch (kind) {
      case PROFILE:
        return {
          id: text('id').trim(),
          behaviour: text('behaviour'),
          numbers: Object.fromEntries(PROFILE_NUMBERS.map(({ name }) => [name, text(name)])),
        };
      case PATH:
        return { id: text('id').trim(), map: level, mode: text('mode'), waits: text('waits'), points };
      default:
        return {
          id: text('id').trim(),
          map: level,
          vitals: text('vitals'),
          level: text('level'),
          profile: text('profile'),
          path: text('path'),
          points,
        };
    }
  }

  function fill(form) {
    const elements = forms[kind].elements;
    const set = (name, value) => {
      elements[name].value = value ?? '';
    };
    set('id', form.id);
    if (kind === PROFILE) {
      set('behaviour', form.behaviour);
      for (const { name } of PROFILE_NUMBERS) {
        set(name, form.numbers[name]);
      }
    } else if (kind === PATH) {
      set('mode', form.mode);
      set('waits', form.waits);
    } else {
      for (const name of ['vitals', 'level', 'profile', 'path']) {
        set(name, form[name]);
      }
    }
  }

  /** Adds the ground point under the screen pixel (`px`, `py`) of the map. */
  async function addPoint(px, py) {
    if (level !== info.level) {
      say(`The map shows ${info.level}; points of ${level} cannot be placed on it.`, true);
      return;
    }
    const { x, y } = screenToWorld(map.currentView(), px, py);
    const response = await fetch(`${HEIGHT_URL}?x=${x}&y=${y}`);
    const { z } = await response.json();
    if (z === null) {
      say('No ground there.', true);
      return;
    }
    points.push({ x: tenth(x), y: tenth(y), z: tenth(z) });
    drawPoints();
    say(`Point ${points.length} at ${tenth(x)}, ${tenth(y)}, ${tenth(z)}.`);
  }

  /**
   * Writes `written` ({ path, text }) over `version` (null for a new file); `tell` shows the
   * outcome. Returns the new version, or null when it was not saved.
   */
  async function writeFile(written, version, tell) {
    const response = await fetch(fileUrl(written.path), { method: 'PUT', headers: editHeaders(ADMIN_HEADERS, version), body: written.text });
    if (response.status === HTTP_CHANGED) {
      tell(`Not saved: ${CHANGED_TEXT}`, true);
      return null;
    }
    if (response.status === HTTP_REFUSED) {
      showProblems((await response.json()).errors);
      tell(`Not saved: ${written.path} has problems (see Problems).`, true);
      return null;
    }
    if (!response.ok) {
      tell(`Not saved: ${response.status} ${await response.text()}`, true);
      return null;
    }
    return response.headers.get('ETag');
  }

  async function save() {
    const written = WRITERS[kind](values());
    if (written.error) {
      say(written.error, true);
      return;
    }
    const saved = await writeFile(written, loaded === written.path ? loadedVersion : null, say);
    if (saved === null) {
      return;
    }
    if (loaded && loaded !== written.path) {
      say(`Saved ${written.path} as a new file; ${loaded} is still there.`);
    } else {
      say(`Saved ${written.path}. Apply to use it.`);
    }
    loaded = written.path;
    loadedVersion = saved;
    await onSaved();
  }

  function sayMob(text, isError = false) {
    mob.status.classList.toggle('error', isError);
    mob.status.textContent = text;
  }

  /** The design file of the mob spawn `key` on the map's level, or null. */
  function mobFile(key) {
    return designFiles.find((file) => file.kind === SPAWN_POINT && file.id === key && file.map === info.level) ?? null;
  }

  /** Shows the card of a retail mob spawn ({ id, level, key, x, y } from the map, or a key alone). */
  function showMob(spawn) {
    const file = mobFile(spawn.key);
    picked = { spawn, file, version: file?.version ?? null };
    mob.card.hidden = false;
    mob.title.textContent = spawn.id ? `${spawn.id}${spawn.level ? ` · level ${spawn.level}` : ''}` : spawn.key;
    const place = spawn.x === undefined ? '' : `At ${Math.round(spawn.x)}, ${Math.round(spawn.y)}. `;
    mob.where.textContent = `${place}${file?.action === 'disable' ? 'Removed by a design file. ' : ''}Key ${spawn.key}.`;
    const form = file && file.action !== 'disable' ? fieldsOf(file) : { level: '', profile: '', path: '' };
    mob.form.elements.level.value = form.level;
    mob.form.elements.level.placeholder = spawn.level ? `level (now ${spawn.level})` : 'level';
    mob.form.elements.profile.value = form.profile;
    mob.form.elements.path.value = form.path;
    sayMob(file ? `Changed by ${file.path}.` : 'Not changed yet.');
  }

  /** Writes the card's change, or takes the mob away (`remove`). */
  async function saveMob(remove) {
    const fields = mob.form.elements;
    const written = spawnPointFile({
      key: picked.spawn.key,
      map: info.level,
      level: fields.level.value,
      profile: fields.profile.value,
      path: fields.path.value,
      remove,
    });
    if (written.error) {
      sayMob(written.error, true);
      return;
    }
    if (remove && !window.confirm('Take this mob out of the game? Delete its file in Design files to bring it back.')) {
      return;
    }
    const saved = await writeFile(written, picked.version, sayMob);
    if (saved === null) {
      return;
    }
    picked.version = saved;
    sayMob(remove ? 'Removed. Apply to use it.' : 'Saved. Apply to use it.');
    await onSaved();
  }

  /** Starts new mobs of the card's kind: the New mobs form with its name and level. */
  function addLike() {
    clear(GROUP);
    forms[GROUP].elements.vitals.value = picked.spawn.id ?? '';
    forms[GROUP].elements.level.value = picked.spawn.level ?? '';
    say('Right-click the map where the new mobs go, give the group an id, and Save.');
  }

  /** Fills the mob list of the New mobs form with the mobs whose id or name has `query`. */
  async function searchMobs(query) {
    const response = await fetch(`${MOB_SEARCH_URL}?q=${encodeURIComponent(query)}`);
    if (!response.ok) {
      return;
    }
    const hits = await response.json();
    document.getElementById('vitals-ids').replaceChildren(...hits.map((hit) => {
      const option = document.createElement('option');
      option.value = hit.id;
      if (hit.name) {
        option.label = hit.name;
      }
      return option;
    }));
  }

  async function remove() {
    const path = loaded ?? designPath(kind, values().id, kind === PROFILE ? null : level);
    if (!window.confirm(`Remove ${path}?`)) {
      return;
    }
    const headers = loaded ? editHeaders(ADMIN_HEADERS, loadedVersion) : ADMIN_HEADERS;
    const response = await fetch(fileUrl(path), { method: 'DELETE', headers });
    if (response.status === HTTP_CHANGED) {
      say(`Not removed: ${CHANGED_TEXT}`, true);
      return;
    }
    if (response.status === HTTP_REFUSED) {
      showProblems((await response.json()).errors);
      say(`Not removed: other files need ${path} (see Problems).`, true);
      return;
    }
    if (!response.ok) {
      say(`Not removed: ${response.status} ${await response.text()}`, true);
      return;
    }
    clear(kind);
    say(`Removed ${path}. Apply to use the change.`);
    await onSaved();
  }

  const failed = (error) => say(String(error.message ?? error), true);
  for (const tab of tabs) {
    tab.addEventListener('click', () => {
      // Another kind is another file; the points stay, so a group can reuse a path's points.
      if (tab.dataset.editor !== kind) {
        loaded = null;
        level = info.level;
      }
      show(tab.dataset.editor);
    });
  }
  document.getElementById('editor-map').addEventListener('contextmenu', (event) => {
    event.preventDefault();
    if (kind === PROFILE) {
      show(GROUP);
    }
    addPoint(event.offsetX, event.offsetY).catch(failed);
  });
  map.onSelect((item) => {
    if (item?.kind === MOB_SPAWNS && item.key) {
      showMob(item);
    }
  });
  mob.form.addEventListener('submit', (event) => {
    event.preventDefault();
    saveMob(false).catch((error) => sayMob(String(error.message ?? error), true));
  });
  document.getElementById('mob-remove').addEventListener('click', () => saveMob(true).catch((error) => sayMob(String(error.message ?? error), true)));
  document.getElementById('mob-like').addEventListener('click', addLike);
  forms[GROUP].elements.vitals.addEventListener('input', (event) => {
    clearTimeout(mobSearchTimer);
    mobSearchTimer = setTimeout(() => searchMobs(event.target.value.trim()).catch(failed), MOB_SEARCH_DELAY_MS);
  });
  document.getElementById('editor-undo').addEventListener('click', () => {
    points.pop();
    drawPoints();
  });
  document.getElementById('editor-clear').addEventListener('click', () => {
    points = [];
    drawPoints();
  });
  document.getElementById('editor-goto').addEventListener('submit', (event) => {
    event.preventDefault();
    const fields = event.target.elements;
    const x = Number(fields.x.value);
    const y = Number(fields.y.value);
    if (fields.x.value.trim() === '' || fields.y.value.trim() === '' || !Number.isFinite(x) || !Number.isFinite(y)) {
      say('x and y must be numbers (metres).', true);
      return;
    }
    map.fit(boxAround([{ x, y }], GOTO_MARGIN_M));
  });
  document.getElementById('editor-zoom-in').addEventListener('click', () => map.zoom(1));
  document.getElementById('editor-zoom-out').addEventListener('click', () => map.zoom(-1));
  document.getElementById('editor-fit').addEventListener('click', () => map.fit());
  document.getElementById('editor-new').addEventListener('click', () => clear(kind));
  document.getElementById('editor-save').addEventListener('click', () => save().catch(failed));
  document.getElementById('editor-delete').addEventListener('click', () => remove().catch(failed));
  show(GROUP);
  map.resize();
  say('Right-click the map to place new mobs.');

  return {
    /** Fills the id lists of the spawn group form from the design files. */
    setFiles(files) {
      designFiles = files;
      idOptions(document.getElementById('profile-ids'), files.filter((file) => file.kind === PROFILE).map((file) => file.id));
      idOptions(
        document.getElementById('path-ids'),
        files.filter((file) => file.kind === PATH && file.map === info.level).map((file) => file.id),
      );
    },
    /** True for the files an editor opens. */
    opens(file) {
      return file.kind in WRITERS || (file.kind === SPAWN_POINT && file.map === info.level);
    },
    /** Opens a design file of an editor's kind, or the card of the mob a spawn point file changes. */
    open(file) {
      if (file.kind === SPAWN_POINT) {
        showMob({ key: file.id });
        return;
      }
      show(file.kind);
      const form = fieldsOf(file);
      fill(form);
      points = form.points ?? [];
      loaded = file.path;
      loadedVersion = file.version;
      level = file.map ?? info.level;
      drawPoints();
      if (points.length > 0 && level === info.level) {
        map.fit(boxAround(points, GOTO_MARGIN_M));
      }
      const elsewhere = file.map && file.map !== info.level ? ` Its level is ${file.map}; the map shows ${info.level}.` : '';
      say(`Opened ${file.path}.${elsewhere}`);
    },
  };
}
