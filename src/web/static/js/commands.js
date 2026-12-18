// ═══════════════════════════════════════════════════════════════════
// GSMM Web UI — suggerimenti dei comandi Minecraft (come in gioco)
//
// Ogni comando ha una o più "varianti" di sintassi:
//   parola          → letterale obbligatorio
//   (a|b|<int>)     → alternative (letterali o segnaposto)
//   <tipo>          → argomento obbligatorio
//   [tipo]          → argomento facoltativo
//   <testo...>      → tutto il resto della riga
// I tipi noti (player, targets, item, effect, …) hanno valori suggeriti.
// ═══════════════════════════════════════════════════════════════════
'use strict';

const MC_COMMANDS = {
  advancement: { v: ['advancement (grant|revoke) <targets> (everything|only|from|until|through) [advancement]'], it: 'Dà o toglie progressi', en: 'Grant or revoke advancements' },
  ban: { v: ['ban <player> [motivo...]'], it: 'Banna un giocatore', en: 'Ban a player' },
  'ban-ip': { v: ['ban-ip <ip> [motivo...]'], it: 'Banna un indirizzo IP', en: 'Ban an IP address' },
  banlist: { v: ['banlist [(ips|players)]'], it: 'Mostra i ban', en: 'Show bans' },
  clear: { v: ['clear [targets] [item] [int]'], it: 'Svuota l\'inventario', en: 'Clear inventory' },
  deop: { v: ['deop <player>'], it: 'Toglie i permessi da operatore', en: 'Remove operator rights' },
  difficulty: { v: ['difficulty [difficulty]'], it: 'Cambia la difficoltà', en: 'Change difficulty' },
  effect: { v: ['effect give <targets> <effect> [seconds] [int] [bool]', 'effect clear [targets] [effect]'], it: 'Dà o toglie effetti', en: 'Give or clear effects' },
  enchant: { v: ['enchant <targets> <enchant> [int]'], it: 'Incanta l\'oggetto in mano', en: 'Enchant held item' },
  experience: { v: ['experience (add|set) <targets> <int> [(levels|points)]', 'experience query <targets> (levels|points)'], it: 'Gestisce l\'esperienza', en: 'Manage experience' },
  xp: { v: ['xp (add|set) <targets> <int> [(levels|points)]', 'xp query <targets> (levels|points)'], it: 'Gestisce l\'esperienza', en: 'Manage experience' },
  fill: { v: ['fill <x> <y> <z> <x> <y> <z> <block> [(replace|destroy|hollow|keep|outline)]'], it: 'Riempie un\'area di blocchi', en: 'Fill an area with blocks' },
  gamemode: { v: ['gamemode <gamemode> [targets]'], it: 'Cambia modalità di gioco', en: 'Change game mode' },
  gamerule: { v: ['gamerule <gamerule> [value]'], it: 'Regole del mondo', en: 'World rules' },
  give: { v: ['give <targets> <item> [int]'], it: 'Dà oggetti', en: 'Give items' },
  help: { v: ['help [command]'], it: 'Elenco comandi', en: 'List commands' },
  kick: { v: ['kick <targets> [motivo...]'], it: 'Espelle un giocatore', en: 'Kick a player' },
  kill: { v: ['kill [targets]'], it: 'Uccide entità', en: 'Kill entities' },
  list: { v: ['list [uuids]'], it: 'Chi è online', en: 'Who is online' },
  locate: { v: ['locate structure <structure>', 'locate biome <biome>'], it: 'Trova strutture o biomi', en: 'Find structures or biomes' },
  me: { v: ['me <azione...>'], it: 'Messaggio in terza persona', en: 'Third-person message' },
  msg: { v: ['msg <targets> <messaggio...>'], it: 'Messaggio privato', en: 'Private message' },
  tell: { v: ['tell <targets> <messaggio...>'], it: 'Messaggio privato', en: 'Private message' },
  op: { v: ['op <player>'], it: 'Rende operatore (admin)', en: 'Make operator (admin)' },
  pardon: { v: ['pardon <bannedplayer>'], it: 'Toglie il ban', en: 'Unban a player' },
  'pardon-ip': { v: ['pardon-ip <ip>'], it: 'Toglie il ban a un IP', en: 'Unban an IP' },
  reload: { v: ['reload'], it: 'Ricarica datapack', en: 'Reload datapacks' },
  'save-all': { v: ['save-all [flush]'], it: 'Salva il mondo', en: 'Save the world' },
  'save-off': { v: ['save-off'], it: 'Disattiva il salvataggio automatico', en: 'Disable autosave' },
  'save-on': { v: ['save-on'], it: 'Riattiva il salvataggio automatico', en: 'Enable autosave' },
  say: { v: ['say <messaggio...>'], it: 'Messaggio a tutti', en: 'Broadcast message' },
  seed: { v: ['seed'], it: 'Mostra il seed', en: 'Show the seed' },
  setblock: { v: ['setblock <x> <y> <z> <block> [(replace|destroy|keep)]'], it: 'Piazza un blocco', en: 'Place a block' },
  setworldspawn: { v: ['setworldspawn [x] [y] [z]'], it: 'Imposta lo spawn del mondo', en: 'Set world spawn' },
  spawnpoint: { v: ['spawnpoint [targets] [x] [y] [z]'], it: 'Imposta lo spawn di un giocatore', en: 'Set player spawn' },
  stop: { v: ['stop'], it: 'Ferma il server', en: 'Stop the server' },
  summon: { v: ['summon <entity> [x] [y] [z]'], it: 'Evoca un\'entità', en: 'Summon an entity' },
  teleport: { v: ['teleport <targets> <x> <y> <z>', 'teleport <targets> <destination>'], it: 'Teletrasporta', en: 'Teleport' },
  tp: { v: ['tp <targets> <x> <y> <z>', 'tp <targets> <destination>'], it: 'Teletrasporta', en: 'Teleport' },
  tellraw: { v: ['tellraw <targets> <json...>'], it: 'Messaggio formattato JSON', en: 'JSON formatted message' },
  tick: { v: ['tick (query|freeze|unfreeze)', 'tick rate <int>', 'tick (step|sprint) <int>'], it: 'Controlla la velocità del mondo', en: 'Control world tick speed' },
  time: { v: ['time set (day|noon|night|midnight|<int>)', 'time add <int>', 'time query (daytime|gametime|day)'], it: 'Cambia l\'ora', en: 'Change the time' },
  title: { v: ['title <targets> (title|subtitle|actionbar) <testo...>', 'title <targets> (clear|reset)'], it: 'Mostra un titolo a schermo', en: 'Show an on-screen title' },
  weather: { v: ['weather (clear|rain|thunder) [seconds]'], it: 'Cambia il meteo', en: 'Change the weather' },
  whitelist: { v: ['whitelist (add|remove) <player>', 'whitelist (on|off|list|reload)'], it: 'Gestisce la whitelist', en: 'Manage the whitelist' },
  worldborder: { v: ['worldborder (set|add) <int> [seconds]', 'worldborder center <x> <z>', 'worldborder get'], it: 'Confine del mondo', en: 'World border' },
};

// Valori suggeriti per tipo
const ITEMS = 'diamond iron_ingot gold_ingot netherite_ingot emerald coal redstone lapis_lazuli copper_ingot diamond_sword diamond_pickaxe diamond_axe diamond_shovel diamond_helmet diamond_chestplate diamond_leggings diamond_boots netherite_sword netherite_pickaxe netherite_chestplate iron_sword iron_pickaxe bow crossbow arrow trident mace shield elytra totem_of_undying ender_pearl golden_apple enchanted_golden_apple cooked_beef bread golden_carrot experience_bottle firework_rocket torch oak_log oak_planks cobblestone stone glass obsidian tnt bed white_bed chest crafting_table furnace anvil enchanting_table beacon name_tag saddle lead bucket water_bucket lava_bucket flint_and_steel compass clock map spyglass shulker_box oak_boat minecart rail powered_rail command_block'.split(' ');
const BLOCKS = 'air stone dirt grass_block cobblestone oak_planks glass sand gravel obsidian bedrock water lava tnt glowstone sea_lantern iron_block gold_block diamond_block emerald_block netherite_block oak_log stone_bricks bricks white_wool white_concrete barrier light command_block chest'.split(' ');
const ENTITIES = 'zombie skeleton creeper spider enderman witch slime phantom drowned husk stray pillager vindicator evoker ravager blaze ghast wither_skeleton piglin warden villager iron_golem snow_golem cow pig sheep chicken horse donkey llama wolf cat fox parrot axolotl bee frog allay armadillo camel sniffer ender_dragon wither lightning_bolt armor_stand item_frame tnt experience_orb boat minecart'.split(' ');
const EFFECTS = 'speed slowness haste mining_fatigue strength instant_health instant_damage jump_boost nausea regeneration resistance fire_resistance water_breathing invisibility blindness night_vision hunger weakness poison wither health_boost absorption saturation glowing levitation luck unluck slow_falling conduit_power dolphins_grace bad_omen hero_of_the_village darkness'.split(' ');
const ENCHANTS = 'sharpness smite bane_of_arthropods knockback fire_aspect looting sweeping_edge efficiency silk_touch fortune unbreaking mending protection fire_protection blast_protection projectile_protection feather_falling respiration aqua_affinity thorns depth_strider frost_walker soul_speed swift_sneak power punch flame infinity luck_of_the_sea lure loyalty impaling riptide channeling multishot quick_charge piercing density breach wind_burst'.split(' ');
const STRUCTURES = 'village_plains village_desert village_savanna village_snowy village_taiga mansion monument stronghold ancient_city trial_chambers desert_pyramid jungle_pyramid igloo swamp_hut pillager_outpost shipwreck ruined_portal buried_treasure fortress bastion_remnant end_city mineshaft trail_ruins'.split(' ');
const BIOMES = 'plains forest birch_forest dark_forest taiga snowy_plains desert savanna jungle badlands swamp mangrove_swamp mushroom_fields cherry_grove meadow ocean deep_ocean warm_ocean river beach stony_peaks jagged_peaks frozen_peaks deep_dark lush_caves dripstone_caves pale_garden'.split(' ');
const GAMERULES_OLD = 'keepInventory doDaylightCycle doWeatherCycle doMobSpawning mobGriefing doFireTick naturalRegeneration doImmediateRespawn playersSleepingPercentage randomTickSpeed showDeathMessages announceAdvancements commandBlockOutput sendCommandFeedback spawnRadius doInsomnia doPatrolSpawning doTraderSpawning doMobLoot doTileDrops fallDamage fireDamage drowningDamage freezeDamage maxEntityCramming disableRaids doLimitedCrafting reducedDebugInfo universalAnger forgiveDeadPlayers'.split(' ');
// Minecraft 1.21.11+ (e 26.x): nomi snake_case
const GAMERULES_NEW = 'keep_inventory advance_time advance_weather spawn_mobs mob_griefing fire_spread_radius_around_player natural_health_regeneration immediate_respawn players_sleeping_percentage random_tick_speed show_death_messages show_advancement_messages command_block_output send_command_feedback respawn_radius spawn_phantoms spawn_patrols spawn_wandering_traders spawn_wardens mob_drops block_drops entity_drops fall_damage fire_damage drowning_damage freeze_damage max_entity_cramming raids limited_crafting reduced_debug_info universal_anger forgive_dead_players pvp spawn_monsters locator_bar tnt_explodes command_blocks_work'.split(' ');

/** true per Minecraft 1.21.11+ e per la numerazione 26.x+ */
function usesNewGamerules() {
  const v = (typeof serverConfig !== 'undefined' && serverConfig?.mc_version) || '';
  const p = v.split(/[.\-]/).map(n => parseInt(n, 10) || 0);
  if (p[0] >= 26) return true;
  return p[0] === 1 && (p[1] > 21 || (p[1] === 21 && p[2] >= 11));
}

function onlinePlayers() {
  return (typeof players !== 'undefined' && players?.online) || [];
}

/** Valori suggeriti per un tipo di argomento. */
function valuesFor(type, prevTokens) {
  switch (type) {
    case 'player': return onlinePlayers();
    case 'bannedplayer': return (typeof players !== 'undefined' && players?.banned) || [];
    case 'targets': case 'destination': return [...onlinePlayers(), '@a', '@p', '@r', '@s', '@e'];
    case 'x': case 'y': case 'z': return ['~', '~ ~ ~'];
    case 'gamemode': return ['survival', 'creative', 'adventure', 'spectator'];
    case 'difficulty': return ['peaceful', 'easy', 'normal', 'hard'];
    case 'bool': case 'flush': return type === 'flush' ? ['flush'] : ['true', 'false'];
    case 'item': return ITEMS;
    case 'block': return BLOCKS;
    case 'entity': return ENTITIES;
    case 'effect': return EFFECTS;
    case 'enchant': return ENCHANTS;
    case 'structure': return STRUCTURES;
    case 'biome': return BIOMES;
    case 'gamerule': return usesNewGamerules() ? GAMERULES_NEW : GAMERULES_OLD;
    case 'value': {
      // gamerule <regola> [valore]: numeri per alcune regole, altrimenti true/false
      const rule = (prevTokens[1] || '').toLowerCase();
      return /speed|percentage|radius|cramming/.test(rule) ? [] : ['true', 'false'];
    }
    case 'command': return Object.keys(MC_COMMANDS);
    case 'seconds': return ['30', '60', '300', '600'];
    case 'uuids': return ['uuids'];
    default: return [];
  }
}

/** Scompone una variante in token di specifica. */
function parseSpec(variant) {
  return variant.split(' ').slice(1).map(tok => {
    const optional = tok.startsWith('[');
    const inner = tok.replace(/^[\[<(]|[\]>)]$/g, '').replace(/^\(|\)$/g, '');
    if (/^\(.*\)$/.test(tok.replace(/^\[|\]$/g, ''))) {
      const alts = tok.replace(/^\[|\]$/g, '').slice(1, -1).split('|');
      return { kind: 'alt', alts, optional, label: tok };
    }
    if (tok.startsWith('<') || tok.startsWith('[')) {
      const rest = inner.endsWith('...');
      return { kind: 'arg', type: inner.replace('...', ''), rest, optional, label: tok };
    }
    return { kind: 'lit', value: tok, label: tok };
  });
}

/** Un token digitato soddisfa una specifica? */
function tokenMatches(spec, tok) {
  if (spec.kind === 'lit') return spec.value.toLowerCase() === tok.toLowerCase();
  if (spec.kind === 'alt') return spec.alts.some(a => a.startsWith('<') || a.toLowerCase() === tok.toLowerCase());
  return true;
}

/**
 * Calcola i suggerimenti per il testo digitato.
 * Restituisce { items: [{value, label, desc}], replaceFrom, hints: [html] }.
 */
function computeSuggestions(input) {
  const text = input.replace(/^\//, '');
  const tokens = text.split(' ');
  const cur = tokens[tokens.length - 1];
  const replaceFrom = text.length - cur.length + (input.startsWith('/') ? 1 : 0);
  const lc = cur.toLowerCase();
  const out = { items: [], replaceFrom, hints: [] };

  if (tokens.length === 1) {
    if (!cur) return out;
    out.items = Object.keys(MC_COMMANDS)
      .filter(c => c.startsWith(lc))
      .sort((a, b) => a.length - b.length || a.localeCompare(b))
      .map(c => ({ value: c, label: c, desc: MC_COMMANDS[c][LANG] || MC_COMMANDS[c].it }));
    return out;
  }

  const cmd = MC_COMMANDS[tokens[0].toLowerCase()];
  if (!cmd) return out;
  const argIdx = tokens.length - 2; // indice dell'argomento corrente
  const seen = new Set();
  for (const variant of cmd.v) {
    const spec = parseSpec(variant);
    // Le parti già scritte devono combaciare con la variante
    let ok = true, restAt = -1;
    for (let i = 0; i < argIdx; i++) {
      const s = spec[i];
      if (!s) { ok = restAt >= 0; break; }
      if (s.rest) { restAt = i; break; }
      if (!tokenMatches(s, tokens[i + 1])) { ok = false; break; }
    }
    if (!ok) continue;
    const curSpec = restAt >= 0 ? spec[restAt] : spec[argIdx];
    // Suggerimento sintattico come in gioco: argomento corrente evidenziato
    const hint = [tokens[0], ...spec.map((s, i) => {
      const lbl = esc(s.label);
      return (restAt >= 0 ? i === restAt : i === argIdx) ? `<b>${lbl}</b>` : lbl;
    })].join(' ');
    if (!out.hints.includes(hint)) out.hints.push(hint);
    if (!curSpec) continue;
    let values = [];
    if (curSpec.kind === 'lit') values = [curSpec.value];
    else if (curSpec.kind === 'alt') values = curSpec.alts.flatMap(a => a.startsWith('<') ? valuesFor(a.slice(1, -1), tokens) : [a]);
    else if (!curSpec.rest) values = valuesFor(curSpec.type, tokens);
    for (const v of values) {
      const bare = v.replace(/^minecraft:/, '');
      if (seen.has(v) || !(v.toLowerCase().startsWith(lc) || bare.startsWith(lc.replace(/^minecraft:/, '')))) continue;
      seen.add(v);
      out.items.push({ value: v, label: v, desc: '' });
    }
  }
  out.items = out.items.slice(0, 60);
  out.hints = out.hints.slice(0, 3);
  return out;
}
