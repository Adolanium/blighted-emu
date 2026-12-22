// SPDX-License-Identifier: AGPL-3.0-or-later
// The layers of the world on the admin pages. A layer is one whole copy of the open world with
// its own players and mobs; all layers have the same map blocks.

/** The number of the first layer: the only one of a world without more. */
export const FIRST_LAYER = 1;

/** The numbers of the live layers of a cell table, in order; the first layer without a table. */
export function layerNumbers(table) {
  const numbers = (table?.layers ?? []).map((entry) => entry.layer);
  return numbers.length > 0 ? numbers : [FIRST_LAYER];
}

/** The picked layer, or the first live one when the picked one is not live. */
export function shownLayer(table, picked) {
  const numbers = layerNumbers(table);
  return numbers.includes(picked) ? picked : numbers[0];
}

function layerTable(table, layer) {
  return table?.layers.find((entry) => entry.layer === layer);
}

/** The owner of each map cell on `layer`: an index into the sims of the table, or null. */
export function cellOwners(table, layer) {
  const owners = layerTable(table, layer)?.owners ?? [];
  return table.blocks.map((block) => owners[block] ?? null);
}

/** One block of `layer` per entry: its number and the id of the sim that runs it (or null). */
export function blockRows(table, layer) {
  return (layerTable(table, layer)?.owners ?? []).map((owner, block) => ({
    block,
    sim: owner === null ? null : table.sims[owner].id,
  }));
}

/** The number of the map block at a world point in metres, or null outside the map. */
export function blockAt(table, x, y) {
  const column = Math.floor(x / table.cell_size_m);
  const row = Math.floor(y / table.cell_size_m);
  if (column < 0 || row < 0 || column >= table.columns || row >= table.rows) {
    return null;
  }
  return table.blocks[row * table.columns + column];
}

/** The ids of the sims that run `layer`. */
export function simsOfLayer(sims, layer) {
  return sims.filter((sim) => sim.layer === layer).map((sim) => sim.id);
}

/** The words of a layer in a list: `Layer 2 · 140 players · full`. */
export function layerText(table, layer) {
  const entry = layerTable(table, layer);
  const players = entry ? ` · ${entry.players} players` : '';
  return `Layer ${layer}${players}${entry?.full ? ' · full' : ''}`;
}

/** Fills the select `box` with the live layers and keeps `picked`; hides `holder` with one layer. */
export function fillLayerSelect(box, holder, table, picked) {
  const numbers = layerNumbers(table);
  const texts = numbers.map((layer) => layerText(table, layer));
  holder.hidden = numbers.length < 2;
  // Drawn again only when it changes: an open list would close with every state.
  const drawn = texts.join('\n');
  if (box.dataset.drawn !== drawn) {
    box.dataset.drawn = drawn;
    box.replaceChildren(...numbers.map((layer, index) => {
      const option = document.createElement('option');
      option.value = String(layer);
      option.textContent = texts[index];
      return option;
    }));
  }
  box.value = String(shownLayer(table, picked));
}
