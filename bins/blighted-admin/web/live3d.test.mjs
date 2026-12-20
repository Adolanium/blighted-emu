// SPDX-License-Identifier: AGPL-3.0-or-later
import { test } from 'node:test';
import assert from 'node:assert/strict';

const {
  GROUND_BANDS,
  MOB_STATE_DEAD,
  CELL_M,
  CELL_REACH_M,
  GROUND_RINGS,
  FAR_CELL_TRIANGLES,
  NEAR_CELL_TRIANGLES,
  cellsAround,
  decodeShapes,
  fromScene,
  faceShade,
  fightLines,
  gridHeight,
  groundBand,
  groundTriangles,
  labelText,
  lerpPosition,
  plantOf,
  plantTriangles,
  sceneTriangles,
  stateGap,
  gridHeightAt,
  holePlanes,
  ringHole,
  ringNeedsLoad,
  ringSquare,
  toScene,
} = await import('./live3d.js');

test('toScene puts north away from a camera looking north, without a mirror', () => {
  const origin = toScene(0, 0, 0);
  const east = toScene(1, 0, 0);
  const north = toScene(0, 1, 0);
  const up = toScene(0, 0, 1);
  assert.deepEqual(up, { x: 0, y: 1, z: -0 });
  assert.equal(north.z < origin.z, true);
  // Right-handed check: east x north must point up, as in the world.
  const cross = {
    x: east.y * north.z - east.z * north.y,
    y: east.z * north.x - east.x * north.z,
    z: east.x * north.y - east.y * north.x,
  };
  assert.equal(cross.y > 0, true);
});

test('lerpPosition starts at from, ends at to, and holds after the gap', () => {
  const from = { x: 0, y: 0, z: 0 };
  const to = { x: 10, y: 20, z: 30 };
  assert.deepEqual(lerpPosition(from, to, 0, 250), from);
  assert.deepEqual(lerpPosition(from, to, 125, 250), { x: 5, y: 10, z: 15 });
  assert.deepEqual(lerpPosition(from, to, 900, 250), to);
  assert.deepEqual(lerpPosition(from, to, 10, 0), to);
});

test('stateGap is the default first, then the measured gap inside its bounds', () => {
  assert.equal(stateGap(null, 1000), 250);
  assert.equal(stateGap(1000, 1240), 240);
  assert.equal(stateGap(1000, 1001), 50);
  assert.equal(stateGap(1000, 9000), 1000);
});

test('labelText names a player and numbers a mob, with health', () => {
  assert.equal(labelText({ name: 'Voks', health: 50, max_health: 100 }, 'player'), 'Voks  50/100');
  assert.equal(labelText({ entity: 7, health: 0, max_health: 30 }, 'mob'), 'Mob 7  0/30');
});

test('fightLines skips a missing target', () => {
  const view = { players: [{ entity: 1, dead: false, target_entity: 99 }], mobs: [] };
  assert.deepEqual(fightLines(view), []);
});

test('fightLines skips a dead attacker and a dead target', () => {
  const view = {
    players: [
      { entity: 1, dead: true, target_entity: 2 },
      { entity: 2, dead: false, target_entity: null },
    ],
    mobs: [
      { entity: 10, state: 2, health: 5, target_entity: 2 },
      { entity: 11, state: MOB_STATE_DEAD, health: 0, target_entity: 2 },
      { entity: 12, state: 3, health: 5, target_entity: 11 },
    ],
  };
  assert.deepEqual(fightLines(view), [{ fromEntity: 10, toEntity: 2 }]);
});

test('fightLines pairs a live attacker with its live target both ways', () => {
  const view = {
    players: [{ entity: 1, dead: false, target_entity: 10 }],
    mobs: [{ entity: 10, state: 3, health: 5, target_entity: 1 }],
  };
  const lines = fightLines(view).map((line) => `${line.fromEntity}->${line.toEntity}`);
  assert.deepEqual(lines.sort(), ['1->10', '10->1']);
});

test('ringSquare snaps its corner to the ring step and centres on the point', () => {
  for (const ring of GROUND_RINGS) {
    const square = ringSquare(1000.7, 2000.2, ring);
    assert.ok(Number.isInteger(square.x0 / ring.step));
    assert.ok(Number.isInteger(square.y0 / ring.step));
    assert.equal(square.side, 2 * ring.half);
    assert.ok(Math.abs(square.x0 + ring.half - 1000.7) < ring.step);
    assert.ok(Math.abs(square.y0 + ring.half - 2000.2) < ring.step);
    assert.ok(2 * ring.half / ring.step + 1 <= 512, 'the height-grid route takes the ring');
  }
});

test('every ring is coarser and wider than the one inside it', () => {
  for (let ring = 1; ring < GROUND_RINGS.length; ring += 1) {
    assert.ok(GROUND_RINGS[ring].half > GROUND_RINGS[ring - 1].half);
    assert.ok(GROUND_RINGS[ring].step > GROUND_RINGS[ring - 1].step);
  }
});

test('ringHole leaves one outer cell of overlap on each side', () => {
  assert.deepEqual(ringHole({ x0: 100, y0: 200, side: 512 }, 8), { x0: 108, y0: 208, side: 496 });
});

test('ringNeedsLoad loads a new ring and one the point has moved a quarter of its half from', () => {
  const ring = { half: 256, step: 2 };
  assert.equal(ringNeedsLoad(null, 0, 0, ring), true);
  assert.equal(ringNeedsLoad({ x: 0, y: 0 }, 60, 0, ring), false);
  assert.equal(ringNeedsLoad({ x: 0, y: 0 }, 70, 0, ring), true);
});

test('holePlanes put a point inside the hole on the negative side of all four planes only', () => {
  const planes = holePlanes({ x0: 10, y0: 20, side: 30 });
  const side = (point) => planes.map(({ normal, constant }) => normal[0] * point.x + normal[1] * point.y + normal[2] * point.z + constant);
  const scene = (x, y) => toScene(x, y, 0);
  assert.ok(side(scene(25, 35)).every((distance) => distance < 0), 'the middle is cut');
  for (const [x, y] of [[5, 35], [45, 35], [25, 15], [25, 55]]) {
    assert.ok(side(scene(x, y)).some((distance) => distance > 0), `${x}, ${y} stays`);
  }
});

test('fromScene undoes toScene on the ground plane', () => {
  assert.deepEqual(fromScene(toScene(12, -34, 5)), { x: 12, y: -34 });
});

test('cellsAround covers the reach square nearest first, each cell once', () => {
  const cells = cellsAround(1000, 1000);
  const perSide = Math.floor((1000 + CELL_REACH_M) / CELL_M) - Math.floor((1000 - CELL_REACH_M) / CELL_M) + 1;
  assert.equal(cells.length, perSide * perSide);
  assert.equal(new Set(cells.map((cell) => cell.key)).size, cells.length);
  assert.ok(cells[0].x0 <= 1000 && cells[0].x0 + CELL_M > 1000, 'the first cell holds the point');
  assert.ok(cells[0].y0 <= 1000 && cells[0].y0 + CELL_M > 1000);
  assert.equal(cells.filter((cell) => cell.budget === NEAR_CELL_TRIANGLES).length, 9, 'the home cell and its eight');
  assert.ok(cells.slice(0, 9).every((cell) => cell.budget === NEAR_CELL_TRIANGLES), 'near cells come first');
  assert.equal(cells.at(-1).budget, FAR_CELL_TRIANGLES);
});

test('decodeShapes reads the header, the corners and the triangles of the binary answer', () => {
  const words = new ArrayBuffer(4 * (3 + 3 * 3 + 3));
  new Uint32Array(words, 0, 3).set([3, 1, 1]);
  new Float32Array(words, 12, 9).set([10, 20, 3, 11, 20, 3, 10, 21, 4]);
  new Uint32Array(words, 48, 3).set([0, 1, 2]);
  const shapes = decodeShapes(words);
  assert.equal(shapes.complete, true);
  assert.deepEqual([...shapes.triangles], [0, 1, 2]);
  const { positions } = sceneTriangles(shapes);
  assert.deepEqual([...positions], [10, 3, -20, 11, 3, -20, 10, 4, -21]);
});

test('gridHeightAt reads the nearest sample and nothing outside the grid', () => {
  const grid = { x0: 0, y0: 0, step: 10, size: 2, heights: [[1, 2], [3, null]] };
  assert.equal(gridHeightAt(grid, 1, 9), 3);
  assert.equal(gridHeightAt(grid, 9, 1), 2);
  assert.equal(gridHeightAt(grid, 10, 10), null, 'off the terrain');
  assert.equal(gridHeightAt(grid, 30, 0), null, 'outside the grid');
});

test('sceneTriangles turns world corners into scene space and keeps the indices', () => {
  const { positions, index } = sceneTriangles({ points: [10, 20, 3, 11, 20, 3, 10, 21, 4], triangles: [0, 1, 2] });
  assert.deepEqual([...positions], [10, 3, -20, 11, 3, -20, 10, 4, -21]);
  assert.deepEqual([...index], [0, 1, 2]);
});

test('gridHeight reads rows from the south and fills missing samples', () => {
  const heights = [
    [1, 2],
    [3, null],
  ];
  assert.equal(gridHeight(heights, 0, 0, -1), 1);
  assert.equal(gridHeight(heights, 1, 0, -1), 3);
  assert.equal(gridHeight(heights, 1, 1, -1), -1);
});

test('groundBand colours by height over the sea, and steep faces as cliffs', () => {
  const band = (height, upShare) => GROUND_BANDS[groundBand(height, upShare, 40)];
  assert.equal(band(30, 1), 'seabed');
  assert.equal(band(41, 1), 'shore');
  assert.equal(band(100, 1), 'grass');
  assert.equal(band(200, 1), 'highland');
  assert.equal(band(400, 1), 'peak');
  assert.equal(band(100, 0.5), 'cliff');
  assert.equal(band(30, 0.5), 'seabed', 'under the sea a slope is still seabed');
});

test('faceShade is a fixed brightness near 1 for each place', () => {
  const shades = Array.from({ length: 200 }, (_, n) => faceShade(n * 6, -n * 7));
  assert.ok(shades.every((shade) => shade >= 0.929 && shade <= 1.071));
  assert.ok(new Set(shades).size > 100, 'places differ');
  assert.equal(faceShade(120, -42), faceShade(120, -42));
});

test('groundTriangles builds two upward faces a cell with bands', () => {
  // Row 0 is south: the north edge is 10 m higher.
  const heights = [
    [50, 50, 50],
    [55, 55, 55],
    [60, 60, 60],
  ];
  const square = { x0: 100, y0: 200, side: 20 };
  const ground = groundTriangles(heights, 3, square, 10, { fill: 0, oceanLevel: 40 });
  assert.equal(ground.bands.length, 2 * 2 * 2, 'four cells, two faces each');
  assert.equal(ground.positions.length, ground.bands.length * 9);
  assert.ok(ground.bands.every((band) => GROUND_BANDS[band] === 'grass'));
  // The first face: south-west, south-east, north-east of the south-west cell.
  assert.deepEqual([...ground.positions.slice(0, 9)], [100, 50, -200, 110, 50, -200, 110, 55, -210]);
  // Every face is wound so its normal points up in the scene.
  for (let face = 0; face < ground.bands.length; face += 1) {
    const p = ground.positions.slice(face * 9, face * 9 + 9);
    const [ux, uy, uz] = [p[3] - p[0], p[4] - p[1], p[5] - p[2]];
    const [vx, vy, vz] = [p[6] - p[0], p[7] - p[1], p[8] - p[2]];
    assert.ok(uz * vx - ux * vz > 0, `face ${face} faces up`);
  }
});

test('groundTriangles lowers by drop and reads the band before the drop', () => {
  const heights = Array.from({ length: 4 }, () => [80, 80, 80, 80]);
  const square = { x0: 0, y0: 0, side: 30 };
  const ground = groundTriangles(heights, 4, square, 10, { fill: 0, oceanLevel: 40, drop: 2 });
  assert.equal(ground.bands.length, 9 * 2);
  assert.equal(ground.positions[1], 78);
  assert.equal(GROUND_BANDS[ground.bands[0]], 'grass');
});

test('plantOf sizes trees and bushes by the size word of their id and skips the rest', () => {
  assert.deepEqual(plantOf('TreeHardwoodHuge'), { tree: true, height: 24 });
  assert.deepEqual(plantOf('TreeIronwoodTiny'), { tree: true, height: 5 });
  assert.deepEqual(plantOf('BananaTreeSmall'), { tree: true, height: 8 });
  assert.equal(plantOf('BushLarge').tree, false);
  assert.ok(plantOf('BushLarge').height > plantOf('BushSmall').height);
  assert.equal(plantOf('Damned_Axeman'), null);
  assert.equal(plantOf('IronVein'), null);
});

test('plantTriangles builds a closed trunk and crown for a tree and one cone for a bush', () => {
  const tree = plantTriangles([{ id: 'TreeHardwoodLarge', x: 100, y: 200, z: 30 }]);
  // A square trunk (4 sides, 2 triangles each) and two six-sided cones (side and base per side).
  assert.equal(tree.index.length / 3, 4 * 2 + 2 * 6 * 2);
  const heights = [];
  for (let corner = 1; corner < tree.positions.length; corner += 3) heights.push(tree.positions[corner]);
  assert.equal(Math.min(...heights), 30, 'the trunk stands on the gatherable point');
  assert.equal(Math.max(...heights), 30 + 18, 'a large tree is 18 m high');
  const bush = plantTriangles([{ id: 'BushSmall', x: 0, y: 0, z: 5 }, { id: 'Skeleton', x: 0, y: 0, z: 5 }]);
  assert.equal(bush.index.length / 3, 6 * 2, 'one cone; the skeleton is left out');
});
