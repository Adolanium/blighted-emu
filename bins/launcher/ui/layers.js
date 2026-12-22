// SPDX-License-Identifier: GPL-3.0-or-later
// The pick list of each world with more than one layer.

/** The text of the choice that leaves the layer to the server. */
const SERVER_CHOOSES = "Automatic";

/** One layer in words: `Layer 2, 24 ms, 312 players, full`. */
export function layerText({ layer, players, full, pingMs }) {
  const parts = [`Layer ${layer}`];
  parts.push(pingMs === null ? "no answer" : `${pingMs} ms`);
  parts.push(players === 1 ? "1 player" : `${players} players`);
  if (full) parts.push("full");
  return parts.join(", ");
}

/**
 * A label and a pick list for each world of the view. `choose(worldId, layer)` gets the choice of
 * the player: a layer number, or null for the server's choice.
 */
export function layerPickers(view, page, choose) {
  return view.layers.map((world) => {
    const label = page.createElement("label");
    label.className = "field-label";
    label.textContent = view.layers.length === 1 ? "Layer" : `Layer of ${world.name}`;
    const pick = page.createElement("select");
    pick.className = "field";
    pick.disabled = view.busy;
    const option = (text, value) => {
      const made = page.createElement("option");
      made.textContent = text;
      made.value = value;
      return made;
    };
    const layers = world.layers.map((layer) => option(layerText(layer), String(layer.layer)));
    pick.append(option(SERVER_CHOOSES, ""), ...layers);
    pick.value = String(view.layerChoices[world.worldId] ?? "");
    pick.addEventListener("change", () => choose(world.worldId, pick.value === "" ? null : Number(pick.value)));
    label.append(pick);
    return label;
  });
}
