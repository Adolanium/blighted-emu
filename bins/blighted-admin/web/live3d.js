// SPDX-License-Identifier: AGPL-3.0-or-later
// The 3D world view: the ground from the height grid in three rings (fine near the camera,
// coarser out to the horizon), coloured by height and slope; the rocks, buildings and props from
// the level collision file as solid lit faces; the trees and bushes from the gatherables; the sea
// at its level; and the players and mobs it is given. Rocks, buildings and plants load in square
// cells that are kept while they stay near, so a move only fetches the new cells.
// `createWorldView` is the view alone, for any source of players and mobs (the live stream here,
// a recording in Captures); `run` is the live page. The pure helpers are exported so node:test
// covers them without three.js.

const VIEW_URL = '/api/live/view';
const STREAM_URL = '/api/live/stream';
const GRID_URL = '/api/world/height-grid';
const INFO_URL = '/api/world/info';
const SHAPES_URL = '/api/world/shapes';
const SPAWNS_URL = '/api/world/spawns';

/**
 * The ground rings, nearest first: half side and sample spacing in metres. Each has 257 samples a
 * side (the height-grid route takes at most 512). The near ring is fine enough to read a path or
 * a ditch; each outer ring has a hole where the ring inside it lies.
 */
export const GROUND_RINGS = Object.freeze([
  Object.freeze({ half: 256, step: 2 }),
  Object.freeze({ half: 1024, step: 8 }),
  Object.freeze({ half: 4096, step: 32 }),
]);
/** A ring loads again when the camera is this share of its half side from the ring's centre. */
const RING_RELOAD_SHARE = 0.25;
/** An outer ring sits this much lower where it meets the ring inside it, so they never flicker. */
const RING_DROP_M = 1.5;
/** Depth used for a ground sample with no height (off the terrain), below the sea, in metres. */
const NO_GROUND_DEPTH_M = 5;
/** Side of one cell of rocks, buildings and plants, in metres. */
export const CELL_M = 256;
/** Cells are shown out to this far from the camera's ground point, in metres. */
export const CELL_REACH_M = 512;
/** Most rock and building triangles of a near cell (the camera's cell and the eight around it)
 * and of a far one. Past it the server keeps the largest bodies, so far cells keep the cliffs and
 * walls and drop the small props (our choice: about a million triangles in all, smooth on a PC). */
export const NEAR_CELL_TRIANGLES = 60000;
export const FAR_CELL_TRIANGLES = 12000;
/** `u32` words of the shapes answer's header (shapes.rs). */
const SHAPES_HEADER_WORDS = 3;
/**
 * The ground colour bands, by height over the sea and slope (our choice, for a readable relief):
 * under the sea, the shore up to SHORE_M, grass, highland from HIGHLAND_M, bare peaks from PEAK_M,
 * and cliffs where the face's up share is under CLIFF_UP_SHARE (about 44 degrees).
 */
export const GROUND_BANDS = Object.freeze(['seabed', 'shore', 'grass', 'highland', 'peak', 'cliff']);
const SHORE_M = 1.5;
const HIGHLAND_M = 120;
const PEAK_M = 320;
const CLIFF_UP_SHARE = 0.72;
/** Opacity of the sea. */
const SEA_OPACITY = 0.7;
/** Each ground face is up to this share lighter or darker than its band (from its place), so a
 * plain of one band still shows its faces. */
const FACE_SHADE_SPREAD = 0.14;
/** A building's outline shows an edge where its faces meet at this angle or more, in degrees, at
 * this opacity: enough to read a wall corner, never a web of lines. */
const EDGE_ANGLE_DEG = 40;
const EDGE_OPACITY = 0.35;
/** Fog: where it starts and where it hides everything, in metres from the camera. */
const FOG_NEAR_M = 600;
const FOG_FAR_M = 4200;
/** Radius of the sky dome around the camera, in metres (inside the far plane). */
const SKY_RADIUS_M = 15000;
/** The colours of the scene by theme (style.css: the game panels' night and day). The sky fades
 * from `skyTop` overhead to `horizon`, which is also the fog. */
const PALETTES = Object.freeze({
  dark: {
    skyTop: 0x06080b, horizon: 0x24303a, shapeFill: 0x8d867a, shapeEdge: 0x2a2620,
    plantFill: 0x2f5a33, sea: 0x173f5f,
    seabed: 0x3a3a2f, shore: 0x7a6d4c, grass: 0x3d5130, highland: 0x55603c, peak: 0x77736a, cliff: 0x5a554c,
  },
  light: {
    skyTop: 0x7fa7c4, horizon: 0xe2dccb, shapeFill: 0xc9bc9c, shapeEdge: 0x4a3f2c,
    plantFill: 0x4f7a3a, sea: 0x4f86ad,
    seabed: 0xa59a74, shore: 0xd8c696, grass: 0x86a35a, highland: 0xa3a466, peak: 0xc8c2b4, cliff: 0x9d9384,
  },
});
/**
 * Plant heights by the size word of a tree or bush gatherable id (`TreeHardwoodLarge`,
 * `BushSmall`), in metres. The world file holds no plant size: these are our choice, so a larger
 * gatherable reads larger in the low-poly view.
 */
const TREE_HEIGHTS_M = Object.freeze([['huge', 24], ['large', 18], ['medium', 12], ['small', 8], ['tiny', 5]]);
const TREE_DEFAULT_M = 10;
const BUSH_HEIGHTS_M = Object.freeze([['huge', 3.5], ['large', 2.5], ['medium', 1.8], ['small', 1.2]]);
const BUSH_DEFAULT_M = 1.8;
/** Shape of a low-poly tree, as shares of its height: the trunk, and two stacked cones of leaves. */
const TRUNK_TOP = 0.35;
const TRUNK_RADIUS = 0.04;
const CROWN_TIERS = Object.freeze([
  { base: 0.25, top: 0.75, radius: 0.34 },
  { base: 0.5, top: 1, radius: 0.24 },
]);
/** A bush is one cone from the ground, its base this share of its height across. */
const BUSH_RADIUS = 0.6;
/** Sides of a trunk and of a cone. */
const TRUNK_SIDES = 4;
const CONE_SIDES = 6;
const THEME_ATTRIBUTE = 'data-theme';
const LIGHT_THEME = 'light';
/** The sea plane is this many far ring sides wide. */
const SEA_SIDES = 2;

/** The dead mob state in `MobState` order (`asleep, idle, chase, attack, return, dead`). */
export const MOB_STATE_DEAD = 5;
/** Opacity of a dead entity. */
const DEAD_OPACITY = 0.35;
/** Marker sizes, in metres. */
const MARKER_RADIUS_M = 0.5;
const PLAYER_HEIGHT_M = 2;
const MOB_HEIGHT_M = 1.6;
/** Height of the label above the top of the marker, in metres. */
const LABEL_GAP_M = 1;
/** Label texture size, in pixels, and its size in the scene, in metres. */
const LABEL_PX = [256, 64];
const LABEL_M = [6, 1.5];
/** Marker colours. */
const PLAYER_COLOUR = 0x4a90e2;
const BOT_COLOUR = 0x9aa5b1;
const MOB_COLOUR = 0xd43f3f;
const FOLLOWED_COLOUR = 0xffd23f;
const FIGHT_LINE_COLOUR = 0xffffff;
/** Ring on the ground under the followed entity, in metres. */
const RING_INNER_M = 1.2;
const RING_OUTER_M = 1.6;

/** Camera: nearest and farthest distance, and the start offset behind and above the player. */
const MIN_ZOOM_M = 5;
const MAX_ZOOM_M = 3000;
const START_BACK_M = 70;
const START_UP_M = 40;
/** The camera offset over a place looked at from above: high enough to clear its rocks and cliffs. */
const PLACE_BACK_M = 340;
const PLACE_UP_M = 110;
const NEAR_PLANE_M = 0.5;
const FAR_PLANE_M = 20000;
const FIELD_OF_VIEW_DEG = 55;
/** Pixel ratio cap. */
const MAX_PIXEL_RATIO = 2;
/** A press that moves farther than this, in pixels, is a drag, not a click. */
const CLICK_SLOP_PX = 6;

/** Gap between two states when none is measured yet, and its bounds, in milliseconds. */
const DEFAULT_STATE_GAP_MS = 250;
const MIN_STATE_GAP_MS = 50;
const MAX_STATE_GAP_MS = 1000;
/** The player list refresh, in milliseconds. */
const PICKER_REFRESH_MS = 5000;

/**
 * The scene point of a world point. The world is x east, y north, z up; the scene is y up and
 * right-handed, so north goes to -z (a plain swap of y and z would mirror the map).
 * @returns {{ x: number, y: number, z: number }}
 */
export function toScene(x, y, z) {
  return { x, y: z, z: -y };
}

/**
 * Where an entity is drawn `elapsedMs` after a state that moved it from `from` to `to`, when the
 * states come `gapMs` apart: a straight line, then it stays at `to`.
 */
export function lerpPosition(from, to, elapsedMs, gapMs) {
  const t = gapMs > 0 ? Math.max(0, Math.min(1, elapsedMs / gapMs)) : 1;
  return {
    x: from.x + (to.x - from.x) * t,
    y: from.y + (to.y - from.y) * t,
    z: from.z + (to.z - from.z) * t,
  };
}

/** The measured gap between two states, kept inside the bounds. */
export function stateGap(previousMs, nowMs) {
  if (previousMs == null) return DEFAULT_STATE_GAP_MS;
  return Math.max(MIN_STATE_GAP_MS, Math.min(MAX_STATE_GAP_MS, nowMs - previousMs));
}

/** True when an entity of `kind` ('player' or 'mob') is dead. */
export function isDead(entity, kind) {
  return kind === 'mob' ? entity.state === MOB_STATE_DEAD || entity.health === 0 : entity.dead;
}

/** The text of an entity's label. */
export function labelText(entity, kind) {
  const name = kind === 'mob' ? `Mob ${entity.entity}` : entity.name;
  return `${name}  ${entity.health ?? 0}/${entity.max_health ?? 0}`;
}

/**
 * Fight lines from each live attacker to its target when the target is present and alive.
 * @returns {Array<{ fromEntity: number, toEntity: number }>}
 */
export function fightLines(view) {
  const players = view.players ?? [];
  const mobs = view.mobs ?? [];
  const alive = new Set();
  for (const player of players) {
    if (!isDead(player, 'player')) alive.add(player.entity);
  }
  for (const mob of mobs) {
    if (!isDead(mob, 'mob')) alive.add(mob.entity);
  }
  const lines = [];
  for (const attacker of [...players, ...mobs]) {
    if (attacker.target_entity == null) continue;
    if (!alive.has(attacker.entity) || !alive.has(attacker.target_entity)) continue;
    lines.push({ fromEntity: attacker.entity, toEntity: attacker.target_entity });
  }
  return lines;
}

/**
 * The scene buffers of a shapes answer (flat world x, y, z corners and corner indices, see
 * decodeShapes): the corners turned into scene space (see toScene) and the indices as they are.
 */
export function sceneTriangles(answer) {
  const positions = new Float32Array(answer.points.length);
  for (let corner = 0; corner < answer.points.length; corner += 3) {
    const at = toScene(answer.points[corner], answer.points[corner + 1], answer.points[corner + 2]);
    positions[corner] = at.x;
    positions[corner + 1] = at.y;
    positions[corner + 2] = at.z;
  }
  return { positions, index: Uint32Array.from(answer.triangles) };
}

/**
 * The low-poly kind and height of a gatherable id: a tree, a bush, or null for anything else.
 * @returns {{ tree: boolean, height: number } | null}
 */
export function plantOf(id) {
  const name = id.toLowerCase();
  const sized = (heights, fallback) => heights.find(([word]) => name.includes(word))?.[1] ?? fallback;
  if (name.includes('tree')) return { tree: true, height: sized(TREE_HEIGHTS_M, TREE_DEFAULT_M) };
  if (name.includes('bush')) return { tree: false, height: sized(BUSH_HEIGHTS_M, BUSH_DEFAULT_M) };
  return null;
}

/**
 * The scene buffers of the trees and bushes among gatherable points ({ id, x, y, z }): a tree is
 * a square trunk under two stacked six-sided cones of leaves, a bush one cone on the ground; every cone and
 * trunk is closed. Other gatherables are left out.
 */
export function plantTriangles(points) {
  const positions = [];
  const index = [];
  const corner = (x, y, z) => {
    const at = toScene(x, y, z);
    positions.push(at.x, at.y, at.z);
    return positions.length / 3 - 1;
  };
  const ring = (x, y, z, radius, sides) => Array.from({ length: sides }, (_, side) => {
    const angle = (2 * Math.PI * side) / sides;
    return corner(x + radius * Math.cos(angle), y + radius * Math.sin(angle), z);
  });
  const cone = (x, y, base, top, radius) => {
    const rim = ring(x, y, base, radius, CONE_SIDES);
    const tip = corner(x, y, top);
    const middle = corner(x, y, base);
    rim.forEach((point, side) => {
      const next = rim[(side + 1) % rim.length];
      index.push(point, next, tip, next, point, middle);
    });
  };
  const prism = (x, y, base, top, radius) => {
    const low = ring(x, y, base, radius, TRUNK_SIDES);
    const high = ring(x, y, top, radius, TRUNK_SIDES);
    low.forEach((point, side) => {
      const next = (side + 1) % low.length;
      index.push(point, low[next], high[next], point, high[next], high[side]);
    });
  };
  for (const point of points) {
    const plant = plantOf(point.id);
    if (!plant) continue;
    const { height } = plant;
    if (plant.tree) {
      prism(point.x, point.y, point.z, point.z + height * TRUNK_TOP, height * TRUNK_RADIUS);
      for (const tier of CROWN_TIERS) {
        cone(point.x, point.y, point.z + height * tier.base, point.z + height * tier.top, height * tier.radius);
      }
    } else {
      cone(point.x, point.y, point.z, point.z + height, height * BUSH_RADIUS);
    }
  }
  return { positions: Float32Array.from(positions), index: Uint32Array.from(index) };
}

/** The height of a height-grid sample (`row` counted from the south edge), `fill` with no ground. */
export function gridHeight(heights, row, column, fill) {
  const height = heights?.[row]?.[column];
  return height == null ? fill : height;
}

/**
 * The brightness factor of the ground face at the scene point (x, z): a fixed hash of the place,
 * from 1 - FACE_SHADE_SPREAD / 2 to 1 + FACE_SHADE_SPREAD / 2, the same on every load.
 */
export function faceShade(x, z) {
  const hash = Math.abs(Math.sin(x * 12.9898 + z * 78.233) * 43758.5453) % 1;
  return 1 + (hash - 0.5) * FACE_SHADE_SPREAD;
}

/** The colour band (an index into GROUND_BANDS) of a ground face: its mean height and up share. */
export function groundBand(height, upShare, oceanLevel) {
  const over = height - oceanLevel;
  if (over < 0) return GROUND_BANDS.indexOf('seabed');
  if (upShare < CLIFF_UP_SHARE) return GROUND_BANDS.indexOf('cliff');
  if (over < SHORE_M) return GROUND_BANDS.indexOf('shore');
  if (over >= PEAK_M) return GROUND_BANDS.indexOf('peak');
  if (over >= HIGHLAND_M) return GROUND_BANDS.indexOf('highland');
  return GROUND_BANDS.indexOf('grass');
}

/**
 * The square of `ring` around (cx, cy): its south-west corner and side. The corner snaps to the
 * ring's step so a reload lines up with the last one.
 */
export function ringSquare(cx, cy, ring) {
  const x0 = Math.floor((cx - ring.half) / ring.step) * ring.step;
  const y0 = Math.floor((cy - ring.half) / ring.step) * ring.step;
  return { x0, y0, side: 2 * ring.half };
}

/** The hole an outer ring with samples `outerStep` apart leaves for the square inside it: one outer
 * cell in from its edge, so the two rings overlap by one cell. */
export function ringHole(inner, outerStep) {
  return { x0: inner.x0 + outerStep, y0: inner.y0 + outerStep, side: inner.side - 2 * outerStep };
}

/** True when a ring loaded around `centre` (null: never loaded) must load again for (x, y). */
export function ringNeedsLoad(centre, x, y, ring) {
  return centre == null || Math.hypot(x - centre.x, y - centre.y) > ring.half * RING_RELOAD_SHARE;
}

/**
 * The cells of rocks, buildings and plants to show around (x, y): every CELL_M cell that meets the
 * square of half side CELL_REACH_M, near cells first and then by distance, each with its triangle
 * budget (near cells more).
 * `key` names a cell and its detail for the cache, so a far cell that comes near loads again.
 * @returns {Array<{ key: string, x0: number, y0: number, budget: number }>}
 */
export function cellsAround(x, y) {
  const first = (value) => Math.floor((value - CELL_REACH_M) / CELL_M);
  const last = (value) => Math.floor((value + CELL_REACH_M) / CELL_M);
  const home = { column: Math.floor(x / CELL_M), row: Math.floor(y / CELL_M) };
  const cells = [];
  for (let row = first(y); row <= last(y); row += 1) {
    for (let column = first(x); column <= last(x); column += 1) {
      const x0 = column * CELL_M;
      const y0 = row * CELL_M;
      const near = Math.max(Math.abs(column - home.column), Math.abs(row - home.row)) <= 1;
      const budget = near ? NEAR_CELL_TRIANGLES : FAR_CELL_TRIANGLES;
      const away = Math.hypot(x0 + CELL_M / 2 - x, y0 + CELL_M / 2 - y);
      cells.push({ key: `${column}:${row}:${budget}`, x0, y0, budget, away });
    }
  }
  return cells.sort((a, b) => b.budget - a.budget || a.away - b.away).map(({ away, ...cell }) => cell);
}

/**
 * The shapes answer (shapes.rs: a header of three `u32`, then the corners as `f32`, then the
 * triangles as `u32`, little-endian) as `{ points, triangles, complete }` over the same bytes.
 */
export function decodeShapes(buffer) {
  const [corners, triangles, complete] = new Uint32Array(buffer, 0, SHAPES_HEADER_WORDS);
  const pointsAt = SHAPES_HEADER_WORDS * 4;
  const trianglesAt = pointsAt + corners * 3 * 4;
  return {
    points: new Float32Array(buffer, pointsAt, corners * 3),
    triangles: new Uint32Array(buffer, trianglesAt, triangles * 3),
    complete: complete === 1,
  };
}

/** The ground height at (x, y) from a loaded grid (`{ x0, y0, step, size, heights }`): the nearest
 * sample, or null outside the grid or off the terrain. */
export function gridHeightAt(grid, x, y) {
  const column = Math.round((x - grid.x0) / grid.step);
  const row = Math.round((y - grid.y0) / grid.step);
  if (row < 0 || column < 0 || row >= grid.size || column >= grid.size) return null;
  return grid.heights[row]?.[column] ?? null;
}

/**
 * The flat-faced ground of a height grid (`heights[row][column]`, row 0 south) over `square`
 * (`{ x0, y0, side }`, `step` metres apart): two triangles a cell, in scene space, facing up, each
 * with its colour band. Missing samples take `fill`; `drop` lowers every corner by that many
 * metres.
 * @returns {{ positions: Float32Array, bands: Uint8Array }}
 */
export function groundTriangles(heights, size, square, step, { fill, oceanLevel, drop = 0 }) {
  const positions = new Float32Array((size - 1) * (size - 1) * 2 * 9);
  const bands = new Uint8Array((size - 1) * (size - 1) * 2);
  let faces = 0;
  const corner = (row, column) => {
    const x = square.x0 + column * step;
    const y = square.y0 + row * step;
    return { x, y, z: gridHeight(heights, row, column, fill) - drop };
  };
  const face = (a, b, c) => {
    let at = faces * 9;
    for (const point of [a, b, c]) {
      positions[at] = point.x;
      positions[at + 1] = point.z;
      positions[at + 2] = -point.y;
      at += 3;
    }
    const [ux, uy, uz] = [b.x - a.x, b.y - a.y, b.z - a.z];
    const [vx, vy, vz] = [c.x - a.x, c.y - a.y, c.z - a.z];
    const nx = uy * vz - uz * vy;
    const ny = uz * vx - ux * vz;
    const nz = ux * vy - uy * vx;
    const upShare = Math.abs(nz) / Math.hypot(nx, ny, nz);
    bands[faces] = groundBand((a.z + b.z + c.z) / 3 + drop, upShare, oceanLevel);
    faces += 1;
  };
  for (let row = 0; row < size - 1; row += 1) {
    for (let column = 0; column < size - 1; column += 1) {
      const southWest = corner(row, column);
      const southEast = corner(row, column + 1);
      const northWest = corner(row + 1, column);
      const northEast = corner(row + 1, column + 1);
      face(southWest, southEast, northEast);
      face(southWest, northEast, northWest);
    }
  }
  return { positions, bands };
}

/**
 * The four planes of a hole (`{ x0, y0, side }`, world metres) in scene space, as normal and
 * constant: a point is inside the hole when it is on the negative side of all four (three.js
 * clips a fragment that is on the negative side of every plane of a `clipIntersection` material).
 * @returns {Array<{ normal: [number, number, number], constant: number }>}
 */
export function holePlanes(hole) {
  const east = hole.x0 + hole.side;
  const north = hole.y0 + hole.side;
  return [
    { normal: [-1, 0, 0], constant: hole.x0 },
    { normal: [1, 0, 0], constant: -east },
    { normal: [0, 0, -1], constant: -north },
    { normal: [0, 0, 1], constant: hole.y0 },
  ];
}

/** The world point (x east, y north) under a scene point. */
export function fromScene(at) {
  return { x: at.x, y: -at.z };
}

async function fetchJson(url) {
  const response = await fetch(url);
  if (!response.ok) {
    throw new Error(`${url}: ${response.status} ${await response.text()}`);
  }
  return response.json();
}

function labelCanvas(text, ratio) {
  const canvas = document.createElement('canvas');
  [canvas.width, canvas.height] = LABEL_PX;
  const context = canvas.getContext('2d');
  context.fillStyle = 'rgba(0, 0, 0, 0.65)';
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.font = 'bold 26px system-ui, sans-serif';
  context.textAlign = 'center';
  context.fillStyle = '#fff';
  context.fillText(text, canvas.width / 2, 30);
  context.fillStyle = '#333';
  context.fillRect(10, 42, canvas.width - 20, 12);
  context.fillStyle = ratio > 0.5 ? '#4caf50' : ratio > 0.2 ? '#ffb300' : '#e53935';
  context.fillRect(10, 42, (canvas.width - 20) * ratio, 12);
  return canvas;
}

/**
 * The 3D world view on `canvas`: the scene, the camera and its controls, the ground, rocks,
 * buildings and plants around the camera's ground point (loaded as the camera moves), and the
 * players and mobs it is given. `info` is `/api/world/info`; `say(text, isError)` shows a status.
 */
export function createWorldView(THREE, { OrbitControls }, { canvas, info, say }) {
  const renderer = new THREE.WebGLRenderer({ canvas, antialias: true });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio ?? 1, MAX_PIXEL_RATIO));
  renderer.localClippingEnabled = true;
  const scene = new THREE.Scene();
  const palette = () => PALETTES[document.documentElement.getAttribute(THEME_ATTRIBUTE) === LIGHT_THEME ? 'light' : 'dark'];
  scene.background = new THREE.Color();
  scene.fog = new THREE.Fog(0, FOG_NEAR_M, FOG_FAR_M);
  const solid = (extra) => new THREE.MeshLambertMaterial({
    flatShading: true, polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1, ...extra,
  });
  // One ground material a ring: an outer ring clips the hole where the ring inside it lies.
  const ringMaterials = GROUND_RINGS.map((_, ring) => solid({
    vertexColors: true,
    clipIntersection: true,
    clippingPlanes: ring === 0 ? [] : [0, 1, 2, 3].map(() => new THREE.Plane()),
  }));
  // Collision meshes are not all wound one way: both sides are drawn so no wall goes missing.
  const materials = {
    shapeFill: solid({ side: THREE.DoubleSide }),
    shapeEdge: new THREE.LineBasicMaterial({ transparent: true, opacity: EDGE_OPACITY }),
    plantFill: solid({}),
    sea: new THREE.MeshLambertMaterial({ transparent: true, opacity: SEA_OPACITY }),
  };
  const sky = new THREE.Mesh(
    new THREE.SphereGeometry(SKY_RADIUS_M, 32, 16),
    new THREE.MeshBasicMaterial({ vertexColors: true, side: THREE.BackSide, fog: false, depthWrite: false }),
  );
  sky.renderOrder = -1;
  scene.add(sky);

  /** Sets the colour of each corner of a ground mesh from its face's band. */
  function colourGround(mesh) {
    const colours = palette();
    const bandColours = GROUND_BANDS.map((band) => new THREE.Color(colours[band]));
    const { bands } = mesh.userData;
    const colour = mesh.geometry.getAttribute('color');
    const position = mesh.geometry.getAttribute('position');
    for (let faceIndex = 0; faceIndex < bands.length; faceIndex += 1) {
      const { r, g, b } = bandColours[bands[faceIndex]];
      const shade = faceShade(position.getX(faceIndex * 3), position.getZ(faceIndex * 3));
      for (let point = faceIndex * 3; point < faceIndex * 3 + 3; point += 1) {
        colour.setXYZ(point, r * shade, g * shade, b * shade);
      }
    }
    colour.needsUpdate = true;
  }

  /** Fades the sky dome from the theme's top colour overhead to its horizon colour. */
  function colourSky() {
    const colours = palette();
    const top = new THREE.Color(colours.skyTop);
    const horizon = new THREE.Color(colours.horizon);
    const positions = sky.geometry.getAttribute('position');
    const colour = new Float32Array(positions.count * 3);
    const mixed = new THREE.Color();
    for (let point = 0; point < positions.count; point += 1) {
      const height = Math.max(0, positions.getY(point) / SKY_RADIUS_M);
      mixed.copy(horizon).lerp(top, Math.sqrt(height));
      colour.set([mixed.r, mixed.g, mixed.b], point * 3);
    }
    sky.geometry.setAttribute('color', new THREE.BufferAttribute(colour, 3));
  }

  /** The ground mesh of each ring (null until loaded), its grid and the centre it was loaded at. */
  const rings = GROUND_RINGS.map(() => ({
    mesh: null, grid: null, centre: null, loading: false, promise: Promise.resolve(),
  }));

  function paint() {
    const colours = palette();
    scene.background.setHex(colours.horizon);
    scene.fog.color.setHex(colours.horizon);
    for (const [name, material] of Object.entries(materials)) material.color.setHex(colours[name]);
    colourSky();
    for (const ring of rings) {
      if (ring.mesh) colourGround(ring.mesh);
    }
  }
  paint();
  new MutationObserver(paint).observe(document.documentElement, { attributes: true, attributeFilter: [THEME_ATTRIBUTE] });

  const camera = new THREE.PerspectiveCamera(FIELD_OF_VIEW_DEG, 1, NEAR_PLANE_M, FAR_PLANE_M);
  const controls = new OrbitControls(camera, renderer.domElement);
  controls.minDistance = MIN_ZOOM_M;
  controls.maxDistance = MAX_ZOOM_M;
  controls.maxPolarAngle = Math.PI / 2.05;
  controls.enableDamping = true;
  scene.add(new THREE.HemisphereLight(0xffffff, 0x3a4a5a, 1.1));
  // A low sun from the south-west, so the faces of the hills and walls read by their shade.
  const sun = new THREE.DirectionalLight(0xfff2cc, 1.8);
  sun.position.set(-400, 450, 300);
  scene.add(sun);

  const resize = () => {
    const rect = canvas.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    renderer.setSize(rect.width, rect.height, false);
    camera.aspect = rect.width / rect.height;
    camera.updateProjectionMatrix();
  };
  new ResizeObserver(resize).observe(canvas);
  resize();

  const sea = new THREE.Mesh(new THREE.PlaneGeometry(1, 1), materials.sea);
  sea.geometry.rotateX(-Math.PI / 2);
  sea.visible = false;
  scene.add(sea);

  /** Takes `object` out of the scene and frees its geometry (the materials stay). */
  function drop(object) {
    if (!object) return;
    scene.remove(object);
    object.traverse((part) => part.geometry?.dispose());
  }

  /** Points the hole planes of the ring outside `index` at that ring's current square. */
  function cutHole(index) {
    const outer = index + 1;
    if (outer >= GROUND_RINGS.length || !rings[index].centre) return;
    const square = ringSquare(rings[index].centre.x, rings[index].centre.y, GROUND_RINGS[index]);
    const planes = holePlanes(ringHole(square, GROUND_RINGS[outer].step));
    ringMaterials[outer].clippingPlanes.forEach((plane, side) => {
      plane.normal.set(...planes[side].normal);
      plane.constant = planes[side].constant;
    });
  }

  const noGround = info.ocean_level - NO_GROUND_DEPTH_M;

  /** Loads ring `index` around (x, y): its height grid, then its mesh, then the holes. */
  async function loadRing(index, x, y) {
    const ring = rings[index];
    const shape = GROUND_RINGS[index];
    ring.loading = true;
    try {
      const square = ringSquare(x, y, shape);
      const half = square.side / 2;
      const grid = await fetchJson(`${GRID_URL}?x=${square.x0 + half}&y=${square.y0 + half}&half=${half}&step=${shape.step}`);
      const { positions, bands } = groundTriangles(grid.heights, grid.size, square, shape.step, {
        fill: noGround, oceanLevel: info.ocean_level, drop: index === 0 ? 0 : RING_DROP_M,
      });
      const geometry = new THREE.BufferGeometry();
      geometry.setAttribute('position', new THREE.BufferAttribute(positions, 3));
      geometry.setAttribute('color', new THREE.BufferAttribute(new Float32Array(positions.length), 3));
      geometry.computeVertexNormals();
      const mesh = new THREE.Mesh(geometry, ringMaterials[index]);
      mesh.userData.bands = bands;
      colourGround(mesh);
      drop(ring.mesh);
      ring.mesh = mesh;
      ring.grid = grid;
      ring.centre = { x: square.x0 + half, y: square.y0 + half };
      scene.add(mesh);
      cutHole(index);
      if (index === GROUND_RINGS.length - 1) {
        const side = square.side * SEA_SIDES;
        const at = toScene(ring.centre.x, ring.centre.y, info.ocean_level);
        sea.scale.set(side, 1, side);
        sea.position.set(at.x, at.y, at.z);
        sea.visible = true;
      }
    } finally {
      ring.loading = false;
    }
  }

  /** The cells of rocks, buildings and plants on show or loading, by key. */
  const cells = new Map();
  /** Whether the site serves no level shapes; said once. */
  let shapesMissingSaid = false;

  async function loadCellShapes(cell) {
    const half = CELL_M / 2;
    const response = await fetch(`${SHAPES_URL}?x=${cell.x0 + half}&y=${cell.y0 + half}&half=${half}&max=${cell.budget}`);
    if (!response.ok) {
      if (!shapesMissingSaid) {
        shapesMissingSaid = true;
        say(`No rocks or buildings: ${await response.text()}`, true);
      }
      return null;
    }
    const { positions, index } = sceneTriangles(decodeShapes(await response.arrayBuffer()));
    const geometry = new THREE.BufferGeometry();
    geometry.setAttribute('position', new THREE.BufferAttribute(positions, 3));
    geometry.setIndex(new THREE.BufferAttribute(index, 1));
    geometry.computeVertexNormals();
    const group = new THREE.Group();
    group.add(
      new THREE.Mesh(geometry, materials.shapeFill),
      new THREE.LineSegments(new THREE.EdgesGeometry(geometry, EDGE_ANGLE_DEG), materials.shapeEdge),
    );
    return group;
  }

  async function loadCellPlants(cell) {
    const box = new URLSearchParams({
      min_x: cell.x0, min_y: cell.y0, max_x: cell.x0 + CELL_M, max_y: cell.y0 + CELL_M, kinds: 'gatherables',
    });
    const { positions, index } = plantTriangles(await fetchJson(`${SPAWNS_URL}?${box}`));
    const geometry = new THREE.BufferGeometry();
    geometry.setAttribute('position', new THREE.BufferAttribute(positions, 3));
    geometry.setIndex(new THREE.BufferAttribute(index, 1));
    geometry.computeVertexNormals();
    return new THREE.Mesh(geometry, materials.plantFill);
  }

  /** Loads the cells near (x, y) that are not on show yet, and drops the ones now too far. */
  function showCells(x, y) {
    const wanted = cellsAround(x, y);
    const keys = new Set(wanted.map((cell) => cell.key));
    for (const [key, entry] of cells) {
      if (keys.has(key)) continue;
      entry.parts.forEach(drop);
      cells.delete(key);
    }
    for (const cell of wanted) {
      if (cells.has(cell.key)) continue;
      const entry = { parts: [] };
      cells.set(cell.key, entry);
      Promise.all([loadCellShapes(cell), loadCellPlants(cell)]).then((parts) => {
        const shown = parts.filter(Boolean);
        if (cells.get(cell.key) !== entry) {
          shown.forEach((part) => part.traverse((piece) => piece.geometry?.dispose()));
          return;
        }
        entry.parts = shown;
        shown.forEach((part) => scene.add(part));
      }).catch((error) => {
        cells.delete(cell.key);
        say(error.message, true);
      });
    }
  }

  /** Brings the ground rings and the cells up to date for the world point (x, y). */
  function showAround(x, y) {
    GROUND_RINGS.forEach((shape, index) => {
      const ring = rings[index];
      if (!ring.loading && ringNeedsLoad(ring.centre, x, y, shape)) {
        ring.promise = loadRing(index, x, y).catch((error) => say(error.message, true));
      }
    });
    showCells(x, y);
  }

  /** Looks at the world point (x, y) from above and to the south, once the ground there is in. */
  async function lookAt(x, y) {
    while (ringNeedsLoad(rings[0].centre, x, y, GROUND_RINGS[0])) {
      showAround(x, y);
      await rings[0].promise;
    }
    const ground = gridHeightAt(rings[0].grid, x, y) ?? info.ocean_level;
    const at = toScene(x, y, ground);
    controls.target.set(at.x, at.y, at.z);
    camera.position.set(at.x, at.y + PLACE_UP_M, at.z + PLACE_BACK_M);
    controls.update();
  }

  const markerGroup = new THREE.Group();
  scene.add(markerGroup);
  const markers = new Map();
  const focusRing = new THREE.Mesh(
    new THREE.RingGeometry(RING_INNER_M, RING_OUTER_M, 32),
    new THREE.MeshBasicMaterial({ color: FOLLOWED_COLOUR, side: THREE.DoubleSide }),
  );
  focusRing.geometry.rotateX(-Math.PI / 2);
  focusRing.visible = false;
  scene.add(focusRing);
  const lines = new THREE.LineSegments(new THREE.BufferGeometry(), new THREE.LineBasicMaterial({ color: FIGHT_LINE_COLOUR }));
  scene.add(lines);
  let linePairs = [];
  let lineCount = 0;

  function colourOf(entity, kind) {
    if (kind === 'mob') return MOB_COLOUR;
    return entity.bot ? BOT_COLOUR : PLAYER_COLOUR;
  }

  function newMarker(entity, kind) {
    const height = kind === 'mob' ? MOB_HEIGHT_M : PLAYER_HEIGHT_M;
    const body = new THREE.Mesh(
      new THREE.CapsuleGeometry(MARKER_RADIUS_M, height - 2 * MARKER_RADIUS_M, 4, 12),
      new THREE.MeshLambertMaterial({ color: colourOf(entity, kind), transparent: true }),
    );
    body.userData = { entity: entity.entity, kind };
    const label = new THREE.Sprite(new THREE.SpriteMaterial({ transparent: true, depthTest: false }));
    label.scale.set(LABEL_M[0], LABEL_M[1], 1);
    label.renderOrder = 1;
    markerGroup.add(body, label);
    const at = toScene(entity.x, entity.y, entity.z);
    return { body, label, kind, height, from: at, to: at, shown: at, labelKey: '' };
  }

  function dropMarker(entity) {
    const marker = markers.get(entity);
    markerGroup.remove(marker.body, marker.label);
    marker.body.geometry.dispose();
    marker.body.material.dispose();
    marker.label.material.map?.dispose();
    marker.label.material.dispose();
    markers.delete(entity);
  }

  function setLabel(marker, text, entity) {
    if (text === marker.labelKey) return;
    const ratio = entity.max_health > 0 ? Math.min(1, entity.health / entity.max_health) : 0;
    marker.label.material.map?.dispose();
    marker.label.material.map = new THREE.CanvasTexture(labelCanvas(text, ratio));
    marker.label.material.needsUpdate = true;
    marker.labelKey = text;
  }

  let focus = null;
  let lastStateMs = null;
  let stateAtMs = performance.now();
  let gapMs = DEFAULT_STATE_GAP_MS;

  /**
   * Shows the players and mobs of one state (`{ players, mobs }`, each with entity, x, y, z,
   * health, max_health and the dead flags of `isDead`); they glide to it over the gap since the
   * last state. `labelOf(entity, kind)` gives each label's text.
   */
  function showState(view, labelOf = labelText) {
    const now = performance.now();
    gapMs = stateGap(lastStateMs, now);
    lastStateMs = now;
    stateAtMs = now;
    const seen = new Set();
    const place = (entity, kind) => {
      seen.add(entity.entity);
      const marker = markers.get(entity.entity) ?? newMarker(entity, kind);
      markers.set(entity.entity, marker);
      marker.from = marker.shown;
      marker.to = toScene(entity.x, entity.y, entity.z);
      marker.body.material.opacity = isDead(entity, kind) ? DEAD_OPACITY : 1;
      marker.body.material.color.setHex(entity.entity === focus ? FOLLOWED_COLOUR : colourOf(entity, kind));
      setLabel(marker, labelOf(entity, kind), entity);
    };
    for (const player of view.players ?? []) place(player, 'player');
    for (const mob of view.mobs ?? []) place(mob, 'mob');
    for (const entity of [...markers.keys()]) {
      if (!seen.has(entity)) dropMarker(entity);
    }
    linePairs = fightLines(view);
  }

  /** Takes every player and mob off the view. */
  function clearState() {
    for (const entity of [...markers.keys()]) dropMarker(entity);
    linePairs = [];
    lastStateMs = null;
  }

  /** Puts the camera behind and above the followed entity. */
  function placeCamera() {
    const marker = markers.get(focus);
    if (!marker) return;
    const at = marker.shown;
    controls.target.set(at.x, at.y + marker.height / 2, at.z);
    camera.position.set(at.x, at.y + START_UP_M, at.z + START_BACK_M);
    controls.update();
  }

  /** Follows the entity `entity` (null: none); the camera moves with it. */
  function setFocus(entity) {
    focus = entity;
    placeCamera();
  }

  const pickListeners = [];
  const raycaster = new THREE.Raycaster();
  let pressAt = null;
  canvas.addEventListener('pointerdown', (event) => {
    pressAt = { x: event.clientX, y: event.clientY };
  });
  canvas.addEventListener('pointerup', (event) => {
    if (!pressAt || Math.hypot(event.clientX - pressAt.x, event.clientY - pressAt.y) > CLICK_SLOP_PX) return;
    const rect = canvas.getBoundingClientRect();
    const pointer = new THREE.Vector2(
      ((event.clientX - rect.left) / rect.width) * 2 - 1,
      -((event.clientY - rect.top) / rect.height) * 2 + 1,
    );
    raycaster.setFromCamera(pointer, camera);
    const hit = raycaster.intersectObjects([...markers.values()].map((marker) => marker.body))[0];
    if (hit) pickListeners.forEach((listener) => listener(hit.object.userData.entity, hit.object.userData.kind));
  });
  window.addEventListener('keydown', (event) => {
    if (event.key.toLowerCase() === 'r' && event.target === document.body) placeCamera();
  });

  function frame() {
    const now = performance.now();
    const followed = markers.get(focus);
    const before = followed ? { ...followed.shown } : null;
    for (const marker of markers.values()) {
      const at = lerpPosition(marker.from, marker.to, now - stateAtMs, gapMs);
      marker.shown = at;
      marker.body.position.set(at.x, at.y + marker.height / 2, at.z);
      marker.label.position.set(at.x, at.y + marker.height + LABEL_GAP_M, at.z);
    }
    if (followed && before) {
      const step = { x: followed.shown.x - before.x, y: followed.shown.y - before.y, z: followed.shown.z - before.z };
      controls.target.add(step);
      camera.position.add(step);
      focusRing.position.set(followed.shown.x, followed.shown.y + 0.05, followed.shown.z);
      focusRing.visible = true;
    } else {
      focusRing.visible = false;
    }
    const points = [];
    for (const { fromEntity, toEntity } of linePairs) {
      const from = markers.get(fromEntity);
      const to = markers.get(toEntity);
      if (from && to) points.push(from.body.position.clone(), to.body.position.clone());
    }
    if (points.length > 0 || lineCount > 0) {
      lines.geometry.dispose();
      lines.geometry = new THREE.BufferGeometry().setFromPoints(points);
      lineCount = points.length;
    }
    controls.update();
    const ground = fromScene(controls.target);
    showAround(ground.x, ground.y);
    sky.position.copy(camera.position);
    renderer.render(scene, camera);
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);

  return {
    lookAt,
    showState,
    clearState,
    setFocus,
    placeCamera,
    onPick: (listener) => pickListeners.push(listener),
  };
}

/** The live page: the view, fed by the live stream of the followed player. */
export async function run(THREE, addons) {
  const statusElement = document.getElementById('status');
  const playerSelect = document.getElementById('player');
  const say = (text, isError = false) => {
    statusElement.classList.toggle('error', isError);
    statusElement.textContent = text;
  };
  const info = await fetchJson(INFO_URL);
  const view = createWorldView(THREE, addons, { canvas: document.getElementById('scene'), info, say });
  let focus = null;
  let source = null;

  function onState(state) {
    view.showState(state);
    const self = (state.players ?? []).find((player) => player.entity === focus);
    if (self) {
      const where = `${self.x.toFixed(1)}, ${self.y.toFixed(1)}, ${self.z.toFixed(1)}`;
      say(`${self.name} at ${where} · HP ${self.health}/${self.max_health} · `
        + `${(state.players ?? []).length} players · ${(state.mobs ?? []).length} mobs near`);
    } else if (focus != null) {
      say('The player is not in the world.', true);
    }
  }

  function follow(entity) {
    focus = entity;
    playerSelect.value = String(entity);
    view.clearState();
    if (source) source.close();
    source = new EventSource(`${STREAM_URL}?focus=${focus}`);
    let first = true;
    source.addEventListener('state', (event) => {
      try {
        onState(JSON.parse(event.data));
        if (first) {
          first = false;
          view.setFocus(focus);
        }
      } catch (error) {
        say(error.message, true);
      }
    });
    source.addEventListener('error', () => say('Live stream lost; it reconnects by itself.', true));
  }

  async function goTo(x, y) {
    focus = null;
    if (source) source.close();
    source = null;
    view.clearState();
    view.setFocus(null);
    say(`Loading the world around ${x.toFixed(0)}, ${y.toFixed(0)}…`);
    await view.lookAt(x, y);
    say(`Looking at ${x.toFixed(0)}, ${y.toFixed(0)}. Pick a player above to follow one.`);
  }

  let lookedAround = false;
  async function refreshPicker() {
    const state = await fetchJson(VIEW_URL);
    const players = [...(state.players ?? [])].sort((a, b) => Number(a.bot) - Number(b.bot)
      || a.name.localeCompare(b.name));
    playerSelect.replaceChildren(...players.map((player) => {
      const option = document.createElement('option');
      option.value = String(player.entity);
      option.textContent = `${player.bot ? 'Bot · ' : ''}${player.name} · ${player.entity}`;
      return option;
    }));
    if (focus != null && players.some((player) => player.entity === focus)) {
      playerSelect.value = String(focus);
    } else if (focus == null && players.length > 0) {
      follow((players.find((player) => !player.bot) ?? players[0]).entity);
    } else if (players.length === 0 && focus == null && !lookedAround) {
      lookedAround = true;
      const middle = info.world_m / 2;
      await goTo(middle, middle);
    }
  }

  document.getElementById('goto').addEventListener('submit', (event) => {
    event.preventDefault();
    const x = Number(document.getElementById('goto-x').value);
    const y = Number(document.getElementById('goto-y').value);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      say('Give x and y in metres.', true);
      return;
    }
    goTo(x, y).catch((error) => say(error.message, true));
  });
  playerSelect.addEventListener('change', () => {
    const entity = Number(playerSelect.value);
    if (Number.isFinite(entity)) follow(entity);
  });
  view.onPick((entity, kind) => {
    if (kind === 'player' && entity !== focus) follow(entity);
  });

  await refreshPicker();
  setInterval(() => refreshPicker().catch((error) => say(error.message, true)), PICKER_REFRESH_MS);
}

if (typeof window !== 'undefined' && document.getElementById('scene')?.dataset.page === 'live3d') {
  const [THREE, controls] = await Promise.all([
    import('three'),
    import('three/addons/controls/OrbitControls.js'),
  ]);
  run(THREE, controls).catch((error) => {
    const statusElement = document.getElementById('status');
    statusElement.classList.add('error');
    statusElement.textContent = error.message;
  });
}
