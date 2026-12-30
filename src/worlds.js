'use strict';

// Worlds mode: concepts the local model invented, each with a set of the user's own pictures. Making them is
// src-tauri/src/worlds.rs; this file is the pool, the Worlds tab, the caption on the board and the panel with
// everything known about a world. Loaded before renderer.js and shares its globals (`state`, `loadImagePool`, …),
// which are only touched once something calls in here.

const worldMode = {
  list: [],               // newest first, as worlds_load gives them
  loadedRoot: null,
  loads: 0,
  loading: null,
  only: null,             // id of the one world to stay in; null = every new board is another world
  poolId: null,           // the world the pool holds; what the BOARD shows is `state.displayedSetId`
  bag: [],
  // Worlds as a category of Categorized: whole boards of one world between the ordinary ones.
  ticked: false,
  every: 4,               // every how many boards is a world
  sinceWorld: 0,          // ordinary boards shown since the last world
  boardId: null,          // the world on the board there; null = an ordinary board
  startWithWorld: false,  // just ticked: show what that means at once
  extras: new Set(),      // in the pool only as members of a world, their type is not ticked
  progress: { running: false, step: '', made: 0, total: 0 },
  deleteArmed: null,
  deleteTimer: null,
  panelReturnFocus: null,
};

const worldsListEl     = document.getElementById('worlds-list');
const worldsRootName   = document.getElementById('worlds-root-name');
const worldsRootChoose = document.getElementById('worlds-root-choose');
const worldsWish       = document.getElementById('worlds-wish');
const worldsCount      = document.getElementById('worlds-count');
const worldsMake       = document.getElementById('worlds-make');
const worldsStatus     = document.getElementById('worlds-status');
const worldsCategory       = document.getElementById('worlds-category');
const worldsCategoryCheck  = document.getElementById('worlds-category-check');
const worldsCategoryCount  = document.getElementById('worlds-category-count');
const worldsCategoryDetail = document.getElementById('worlds-category-detail');
const worldsCategoryEvery  = document.getElementById('worlds-category-every');
const worldsCategoryMake   = document.getElementById('worlds-category-make');
const worldCaption     = document.getElementById('world-caption');
const worldPanel       = document.getElementById('world-panel');
const worldPanelBody   = document.getElementById('world-panel-body');
const worldPanelTitle  = document.getElementById('world-panel-title');
const worldPanelClose  = document.getElementById('world-panel-close');

function worldEl(tag, className, text) {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
}

function worldById(id) {
  return worldMode.list.find(world => world.id === id) || null;
}

// The world on the board, which after an arrow back is an older one than the pool's.
function displayedWorld() {
  return ['worlds', 'categorized'].includes(state.browseMode) ? worldById(state.displayedSetId) : null;
}

function worldImages(world) {
  return world.pictures
    .map(picture => categorizedImageFor(picture.path))
    .filter(image => image && mayShowInSet(image));
}

function worldPoolLabel(world) {
  return world ? `World · ${world.name}` : 'Worlds';
}

// ------------------------------------------------------------ the pool

// Members resolve through the hashes the library scan writes, so this must run after one.
function loadWorlds() {
  worldMode.loading = readWorlds(++worldMode.loads);
  return worldMode.loading;
}

async function readWorlds(load) {
  const root = state.categorizedRoot;
  if (!root) {
    worldMode.list = [];
  } else {
    try {
      const list = await window.viewerAPI.worldsLoad(root);
      // Of two at once the later one knows more, whichever is done first: wait for that one.
      if (load !== worldMode.loads) return worldMode.loading;
      if (root !== state.categorizedRoot) return;
      worldMode.list = list.reverse();
    } catch (error) {
      console.error('Failed to load the worlds:', error);
      showToast(String(error));
      return;
    }
  }
  worldMode.loadedRoot = root;
  worldMode.bag = [];
  if (!worldById(worldMode.poolId)) worldMode.poolId = null;
  if (worldMode.only && !worldById(worldMode.only)) worldMode.only = null;
  renderWorldsPanel();
  syncWorldsCategory();
  syncWorldCaption();
}

// Every world with something to show is seen once before any comes again.
function drawNextWorld() {
  if (worldMode.only) return worldById(worldMode.only);
  const world = peekNextWorld(worldMode.poolId);
  if (world) worldMode.bag.pop();
  return world;
}

function peekNextWorld(last) {
  const shown = worldMode.list.filter(world => worldImages(world).length);
  if (!shown.length) return null;
  worldMode.bag = worldMode.bag.filter(id => shown.some(world => world.id === id));
  if (!worldMode.bag.length) {
    worldMode.bag = shuffled(shown.map(world => world.id));
    if (worldMode.bag.length > 1 && worldMode.bag.at(-1) === last) worldMode.bag.unshift(worldMode.bag.pop());
  }
  return worldById(worldMode.bag.at(-1));
}

// For a new board. Keeps the history, unlike `loadImagePool`.
function rotateWorld() {
  const world = drawNextWorld();
  if (!world || world.id === worldMode.poolId) return false;
  worldMode.poolId = world.id;
  state.allImages = worldImages(world).sort((a, b) => b.modified - a.modified);
  syncEmptyState();
  return true;
}

function applyWorldsPool(showId = null) {
  claimPoolLoad();
  const world = worldById(showId) || worldById(worldMode.only) || worldById(worldMode.poolId) || drawNextWorld();
  worldMode.poolId = world ? world.id : null;
  loadImagePool(world ? worldImages(world) : [], worldPoolLabel(world), 'worlds');
  announce(world ? `World: ${world.name}. ${world.tagline}` : 'No worlds yet');
}

async function enterWorldsMode() {
  state.viewedBrowseMode = 'worlds';
  renderFolderPanelSections();
  if (!state.categorizedRoot) {
    loadImagePool([], 'No categorized root', 'worlds');
    return;
  }
  if (!hasCategorizedScan()) {
    await enterCategorizedMode(state.categorizedRoot, { targetMode: 'worlds' });
    return;
  }
  const current = claimPoolLoad();
  if (worldMode.loadedRoot !== state.categorizedRoot) await loadWorlds();
  if (current()) applyWorldsPool();
}

// null = any world.
function selectWorld(id) {
  worldMode.only = id;
  worldMode.bag = [];
  if (!id) worldMode.poolId = null;
  applyWorldsPool();
}

// ------------------------------------------------------------ as a category of Categorized

// World members never join the types' images: 24 among 20,000 would never be seen together. A board is one or
// the other, and carries which (`draw.worldId`, then the history's `setId`), because the next one is planned
// while this one is still up.
function worldsInCategorized() {
  return state.browseMode === 'categorized' && worldMode.ticked && worldMode.list.length > 0;
}

// Which world a new board is made of, or null for an ordinary one. Only looks: a board planned ahead may be
// dropped again, and its turn must not be lost with it. `noteBoard` counts, once it is up.
function nextBoardWorld() {
  if (!worldsInCategorized()) return null;
  if (state.categorizedCategoryFilter.size && worldMode.sinceWorld + 1 < worldMode.every) return null;
  return peekNextWorld(worldMode.boardId)?.id || null;
}

// A board is up. `isNew` = not the same one dealt again, say for another image count.
function noteBoard(worldId, isNew) {
  worldMode.boardId = worldId;
  if (state.browseMode !== 'categorized') return;
  if (worldId) {
    worldMode.sinceWorld = 0;
    worldMode.bag = worldMode.bag.filter(id => id !== worldId);
  } else if (isNew) {
    worldMode.sinceWorld++;
  }
}

// The world a board really can be made of: with nothing else ticked there is no ordinary board.
function usableBoardWorld(id) {
  if (!worldsInCategorized()) return null;
  if (worldById(id)) return id;
  return state.categorizedCategoryFilter.size ? null : nextBoardWorld();
}

// The images a board draws from: one world's, or the pool without what is only there for a world. Hidden
// images have left the pool, so they stay away from both.
function boardSource(worldId = worldMode.boardId) {
  if (state.browseMode !== 'categorized') return state.allImages;
  const world = worldMode.ticked && worldById(worldId);
  if (world) {
    const pool = new Set(state.allImages.map(image => image.path));
    return worldImages(world).filter(image => pool.has(image.path)).sort((a, b) => b.modified - a.modified);
  }
  if (!worldMode.extras.size) return state.allImages;
  return state.allImages.filter(image => !worldMode.extras.has(image.path) || inCategoryFilter(image));
}

// Categorized's pool, with the members of the worlds when those are ticked.
function withWorldMembers(images) {
  worldMode.extras = new Set();
  if (!worldMode.ticked) return images;
  const pool = new Set(images.map(image => image.path));
  const extra = [];
  for (const image of worldMode.list.flatMap(worldImages)) {
    if (pool.has(image.path)) continue;
    pool.add(image.path);
    worldMode.extras.add(image.path);
    extra.push(image);
  }
  return [...images, ...extra];
}

// Before the first board of a new pool.
function startCategorizedBoards() {
  worldMode.boardId = worldMode.startWithWorld && worldsInCategorized() ? peekNextWorld(null)?.id || null : null;
  worldMode.sinceWorld = worldMode.boardId ? 0 : 1;
  worldMode.startWithWorld = false;
}

function setWorldsTicked(on) {
  worldMode.ticked = on;
  worldMode.startWithWorld = on;
  loadCategorizedPool();
}

// Worlds were made or deleted, here or in another window, while Categorized shows them.
function followWorldsInCategorized(before) {
  if (state.browseMode !== 'categorized' || !worldMode.ticked) return;
  if (!state.allImages.length || !worldMode.list.length) {
    loadCategorizedPool();
    return;
  }
  const pool = new Set(state.allImages.map(image => image.path));
  const added = worldMode.list.filter(world => !before.has(world.id)).flatMap(worldImages)
    .filter(image => !pool.has(image.path) && !inCategoryFilter(image) && !worldMode.extras.has(image.path));
  if (added.length) {
    for (const image of added) worldMode.extras.add(image.path);
    state.allImages = [...state.allImages, ...new Set(added)].sort((a, b) => b.modified - a.modified);
  }
  // One planned ahead may be of a world that is gone.
  clearSlideshowPreload();
  if (worldMode.boardId && !worldById(worldMode.boardId)) refresh({ rotate: true });
  else scheduleSlideshowPreload();
}

function syncWorldsCategory() {
  const count = worldMode.list.length;
  worldsCategory.hidden = !state.categorizedRoot;
  worldsCategory.classList.toggle('on', worldMode.ticked && count > 0);
  worldsCategoryCheck.checked = worldMode.ticked && count > 0;
  worldsCategoryCheck.disabled = !count;
  worldsCategoryCount.textContent = count ? `${count} world${count === 1 ? '' : 's'}` : '';
  const alone = worldMode.ticked && !state.categorizedCategoryFilter.size;
  worldsCategoryDetail.textContent = !count ? (worldMode.progress.running ? worldMode.progress.step : 'None yet')
    : alone ? 'Every board is one world' : 'Whole boards of one world';
  worldsCategoryEvery.hidden = !count || alone;
  worldsCategoryEvery.value = String(worldMode.every);
  worldsCategoryMake.hidden = count > 0;
  worldsCategoryMake.disabled = worldMode.progress.running;
}

// ------------------------------------------------------------ making one

async function makeWorlds({ wish = '', count = 1, fromImage = null } = {}) {
  if (worldMode.progress.running) {
    showToast('A world is being made already');
    return [];
  }
  if (!hasCategorizedScan()) {
    showToast('Choose a categorized root first');
    return [];
  }
  const root = state.categorizedRoot;
  const before = new Set(worldMode.list.map(world => world.id));
  // What the ticked types and View would show plainly right now, and nothing else.
  const paths = state.categorizedImages
    .filter(image => inCategoryFilter(image) && viewDecision(image, true) === 'show')
    .map(image => image.path);
  onWorldsProgress({ running: true, step: 'Starting…', made: 0, total: count });
  showToast(fromImage ? 'Making a world from this image…' : 'Making a world…');
  try {
    const made = await window.viewerAPI.worldsMake({
      root, paths, wish, count, fromImage,
      onScreen: state.displayedSlots.filter(path => path && !isVeiled(path)),
    });
    if (root !== state.categorizedRoot) return made;
    await loadWorlds();
    const world = worldById(made[0]);
    if (!world) return made;
    followWorldsInCategorized(before);
    const looking = state.browseMode === 'worlds'
      || (state.viewedBrowseMode === 'worlds' && folderPanel.classList.contains('open'));
    if (worldsInCategorized()) {
      worldMode.boardId = world.id;
      refresh();
      showToast(`New world: ${world.name}`);
    } else if (looking) {
      if (worldMode.only) worldMode.only = world.id;
      applyWorldsPool(world.id);
      showToast(`New world: ${world.name}`);
    } else {
      // Someone looking at something else keeps their board; W goes there.
      worldMode.poolId = world.id;
      if (worldMode.only) worldMode.only = world.id;
      showToast(`New world: ${world.name} — press W to see it`);
    }
    persistSettings();
    return made;
  } catch (error) {
    // Those finished before it went wrong are kept.
    await worldsChanged();
    showToast(String(error));
    worldsStatus.textContent = String(error);
    return [];
  } finally {
    worldMode.progress = { running: false, step: '', made: 0, total: 0 };
    syncWorldsMaking();
    syncWorldsCategory();
  }
}

function onWorldsProgress(progress) {
  worldMode.progress = progress;
  syncWorldsMaking();
  syncWorldsCategory();
}

function syncWorldsMaking() {
  const { running, step, made, total } = worldMode.progress;
  worldsMake.textContent = running ? 'Stop' : 'Make';
  worldsMake.setAttribute('aria-label', running ? 'Stop making worlds' : 'Make new worlds with the local model');
  worldsWish.disabled = running;
  worldsCount.disabled = running;
  if (running) worldsStatus.textContent = total > 1 ? `${made + 1} of ${total}: ${step}` : step;
  else if (/…$/.test(worldsStatus.textContent) || !worldsStatus.textContent) {
    worldsStatus.textContent = 'Uses the ticked types and what View shows.';
  }
}

async function deleteWorld(id) {
  if (worldMode.deleteArmed !== id) {
    clearTimeout(worldMode.deleteTimer);
    worldMode.deleteArmed = id;
    worldMode.deleteTimer = setTimeout(() => {
      worldMode.deleteArmed = null;
      renderWorldsPanel();
    }, 4000);
    renderWorldsPanel();
    return;
  }
  clearTimeout(worldMode.deleteTimer);
  worldMode.deleteArmed = null;
  try {
    await window.viewerAPI.worldsDelete(id);
    await worldsChanged();
  } catch (error) {
    showToast(String(error));
  }
}

// From any window. The board only changes if its world is gone, or if there was none to show.
async function worldsChanged() {
  if (worldMode.loadedRoot === null) return;
  const had = worldMode.poolId;
  const before = new Set(worldMode.list.map(world => world.id));
  await loadWorlds();
  followWorldsInCategorized(before);
  if (state.browseMode === 'worlds' && (had !== worldMode.poolId || !worldMode.poolId)) applyWorldsPool();
}

// ------------------------------------------------------------ the tab

function renderWorldsPanel() {
  worldsRootName.textContent = state.categorizedRoot ? baseName(state.categorizedRoot) : 'No root chosen';
  if (state.viewedBrowseMode !== 'worlds') return;
  syncWorldsMaking();
  worldsListEl.textContent = '';
  if (!worldMode.list.length) {
    worldsListEl.append(worldEl('div', 'categories-empty', state.categorizedRoot
      ? 'No worlds yet. Make one: the local model invents a concept and picks images for it, in 15 to 30 seconds.'
      : 'Choose a categorized root first.'));
    return;
  }
  const showing = displayedWorld();
  const addRow = (label, count, id) => {
    const row = worldEl('div', 'favorites-row');
    const active = state.browseMode === 'worlds' && worldMode.only === id;
    row.classList.toggle('current', active);
    const select = worldEl('button', 'favorites-row-select');
    select.type = 'button';
    select.setAttribute('aria-pressed', String(active));
    const isShowing = id && showing?.id === id && !active;
    select.append(
      worldEl('span', 'favorites-row-name', `${isShowing ? '▸ ' : ''}${label}`),
      worldEl('span', 'favorites-row-count', count),
    );
    select.addEventListener('click', () => selectWorld(id));
    row.append(select);
    worldsListEl.append(row);
    return row;
  };
  addRow('Any world', `${worldMode.list.length}`, null);
  for (const world of worldMode.list) {
    const row = addRow(world.name, `${worldImages(world).length} images`, world.id);
    const info = worldEl('button', 'favorites-row-action', 'Info');
    info.type = 'button';
    info.setAttribute('aria-label', `About ${world.name}`);
    info.addEventListener('click', () => {
      setFolderPanelOpen(false);
      openWorldPanel(world);
    });
    const armed = worldMode.deleteArmed === world.id;
    const remove = worldEl('button', `favorites-row-action${armed ? ' armed' : ''}`, armed ? 'Delete?' : '✕');
    remove.type = 'button';
    remove.setAttribute('aria-label', armed ? `Confirm deleting ${world.name}` : `Delete ${world.name}`);
    remove.addEventListener('click', () => deleteWorld(world.id));
    row.append(info, remove);
  }
}

// ------------------------------------------------------------ the caption and the panel

function syncWorldCaption() {
  const world = displayedWorld();
  worldCaption.hidden = !world;
  if (!world) return;
  worldCaption.textContent = '';
  worldCaption.append(worldEl('strong', '', world.name), worldEl('span', '', world.tagline));
  worldCaption.setAttribute('aria-label', `World: ${world.name}. ${world.tagline} Show details`);
}

function worldPanelOpen() {
  return worldPanel.classList.contains('open');
}

function closeWorldPanel({ restoreFocus = true } = {}) {
  if (!worldPanelOpen()) return;
  worldPanel.classList.remove('open');
  if (restoreFocus && worldMode.panelReturnFocus?.isConnected) worldMode.panelReturnFocus.focus({ preventScroll: true });
  worldMode.panelReturnFocus = null;
}

function toggleWorldPanel() {
  if (worldPanelOpen()) closeWorldPanel();
  else if (displayedWorld()) openWorldPanel(displayedWorld());
}

// `path` = the image it was asked about; what that one is comes first then.
function openWorldPanel(world, path = null) {
  const section = title => {
    const el = worldEl('section');
    el.append(worldEl('h3', '', title));
    worldPanelBody.append(el);
    return el;
  };
  const facts = (parent, rows) => {
    const list = worldEl('dl');
    for (const [name, value] of rows) {
      if (value) list.append(worldEl('dt', '', name), worldEl('dd', '', value));
    }
    parent.append(list);
  };

  worldPanelTitle.textContent = world.name;
  worldPanelBody.textContent = '';
  worldPanelBody.append(worldEl('p', 'world-tagline', world.tagline));

  const picture = path && world.pictures.find(one => one.path === path);
  if (picture) {
    const about = section('This image');
    about.append(worldEl('p', 'world-role', picture.role));
    facts(about, [
      ['Motif', picture.motif],
      ['Really', picture.title],
      ['Place', picture.place],
      ['Type', picture.kind],
      ['Description', picture.description],
      ['File', baseName(picture.path)],
    ]);
  }

  const concept = section('The world');
  concept.append(worldEl('p', '', world.premise));
  facts(concept, [['Rule', world.rule], ['Mood', world.mood.join(', ')]]);

  const motifs = section('Looked for');
  facts(motifs, world.motifs.map(motif => [motif.name, `${motif.words.join(', ')} (${formatCount(motif.found)} found)`]));

  const shown = world.pictures.filter(one => {
    const image = categorizedImageFor(one.path);
    return image && mayShowInSet(image);
  });
  const hidden = world.pictures.length - shown.length;
  const pictures = section(`Images (${shown.length})`);
  const list = worldEl('ol', 'world-pictures');
  for (const one of shown) {
    const item = worldEl('li', one === picture ? 'current' : '');
    item.append(worldEl('span', '', one.role), worldEl('small', '', one.title));
    list.append(item);
  }
  pictures.append(list);

  const made = section('How it was made');
  facts(made, [
    ['Your wish', world.wish],
    ['From image', world.fromImage],
    ['Angle', world.angle],
    ['Model', world.model],
    ['Made', new Date(world.createdAt).toLocaleString()],
    ['Chosen from', `${formatCount(world.candidates)} candidates, out of ${formatCount(world.considered)} images`],
    ['Not shown', [
      hidden ? `${hidden} hidden by View` : '',
      world.missing ? `${world.missing} no longer in the library` : '',
    ].filter(Boolean).join(', ')],
  ]);

  if (!worldPanelOpen()) worldMode.panelReturnFocus = document.activeElement;
  worldPanel.classList.add('open');
  worldPanelBody.scrollTop = 0;
  worldPanelClose.focus({ preventScroll: true });
}

// The world's items in the image menu. `button(label, run)` adds one.
function appendWorldMenu(path, button) {
  const world = displayedWorld();
  if (world) button(`About this world: ${world.name}`, () => openWorldPanel(world, path));
  if (usesCategorizedRoot() && hasCategorizedScan() && !worldMode.progress.running && !isVeiled(path)) {
    button('Make a world from this image', () => makeWorlds({ fromImage: path }));
  }
}

// What an agent sees of a world (window.SIV).
function worldSummary(world) {
  if (!world) return null;
  const { id, name, tagline, premise, rule, mood, motifs, wish, fromImage, angle, model, createdAt } = world;
  return { id, name, tagline, premise, rule, mood, motifs, wish, fromImage, angle, model, createdAt, images: worldImages(world).length };
}

worldsMake.addEventListener('click', () => {
  if (worldMode.progress.running) {
    window.viewerAPI.worldsStop();
    worldsStatus.textContent = 'Stopping after this step…';
    return;
  }
  makeWorlds({ wish: worldsWish.value.trim(), count: Number(worldsCount.value) || 1 });
});
worldsWish.addEventListener('keydown', event => {
  if (event.key === 'Enter' && !worldMode.progress.running) worldsMake.click();
  if (event.key === 'Escape') worldsWish.blur();
});
worldsCategoryCheck.addEventListener('change', () => setWorldsTicked(worldsCategoryCheck.checked));
worldsCategoryEvery.addEventListener('change', () => {
  worldMode.every = Number(worldsCategoryEvery.value);
  persistSettings();
});
worldsCategoryMake.addEventListener('click', () => makeWorlds());
worldsRootChoose.addEventListener('click', () => chooseCategorizedRoot('worlds'));
worldCaption.addEventListener('click', () => toggleWorldPanel());
worldPanelClose.addEventListener('click', () => closeWorldPanel());
document.addEventListener('pointerdown', event => {
  if (!worldPanel.contains(event.target) && !worldCaption.contains(event.target)) closeWorldPanel({ restoreFocus: false });
});
window.viewerAPI.onWorldsProgress(onWorldsProgress).catch(error => console.error('Failed to listen for worlds:', error));
window.viewerAPI.onWorldsChanged(worldsChanged).catch(error => console.error('Failed to listen for worlds:', error));
