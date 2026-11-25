// Slack-style `:shortcode:` emoji: rendering them in messages, and the `:word` autocomplete in
// the message box. A curated set of the common Slack/GitHub names (not all of Unicode). Pure.
import { fuzzyMatch } from './fuzzy';
import shipitPng from '../assets/shipit.png';

/** Shortcode (without colons) -> emoji. Aliases share a glyph; the first name is the main one. */
const TABLE: Array<[string, string]> = [
  // gestures & people
  ['+1 thumbsup', '👍'], ['-1 thumbsdown', '👎'], ['ok_hand', '👌'], ['wave', '👋'], ['clap', '👏'],
  ['raised_hands', '🙌'], ['pray', '🙏'], ['muscle', '💪'], ['point_up', '☝️'], ['point_down', '👇'],
  ['point_left', '👈'], ['point_right', '👉'], ['v', '✌️'], ['crossed_fingers', '🤞'], ['handshake', '🤝'],
  ['eyes', '👀'], ['brain', '🧠'], ['facepalm face_palm', '🤦'], ['shrug', '🤷'], ['writing_hand', '✍️'],
  ['raised_hand hand', '✋'], ['fist', '✊'], ['metal', '🤘'], ['call_me_hand', '🤙'], ['salute saluting_face', '🫡'],
  // faces
  ['smile', '😄'], ['smiley', '😃'], ['grinning', '😀'], ['grin', '😁'], ['laughing satisfied', '😆'],
  ['joy', '😂'], ['rofl rolling_on_the_floor_laughing', '🤣'], ['sweat_smile', '😅'], ['slightly_smiling_face', '🙂'],
  ['upside_down_face', '🙃'], ['wink', '😉'], ['blush', '😊'], ['innocent', '😇'], ['heart_eyes', '😍'],
  ['star_struck', '🤩'], ['kissing_heart', '😘'], ['yum', '😋'], ['stuck_out_tongue', '😛'],
  ['stuck_out_tongue_winking_eye', '😜'], ['zany_face', '🤪'], ['thinking_face thinking', '🤔'],
  ['face_with_monocle monocle', '🧐'], ['nerd_face nerd', '🤓'], ['sunglasses', '😎'], ['smirk', '😏'],
  ['neutral_face', '😐'], ['expressionless', '😑'], ['no_mouth', '😶'], ['roll_eyes face_with_rolling_eyes', '🙄'],
  ['grimacing', '😬'], ['relieved', '😌'], ['pensive', '😔'], ['sleepy', '😪'], ['sleeping', '😴'],
  ['mask', '😷'], ['face_with_thermometer', '🤒'], ['nauseated_face', '🤢'], ['exploding_head mind_blown', '🤯'],
  ['cowboy_hat_face cowboy', '🤠'], ['partying_face party', '🥳'], ['confused', '😕'], ['worried', '😟'],
  ['frowning', '😦'], ['open_mouth', '😮'], ['astonished', '😲'], ['flushed', '😳'], ['pleading_face', '🥺'],
  ['cry', '😢'], ['sob', '😭'], ['scream', '😱'], ['confounded', '😖'], ['persevere', '😣'], ['disappointed', '😞'],
  ['sweat', '😓'], ['weary', '😩'], ['tired_face', '😫'], ['yawning_face', '🥱'], ['triumph', '😤'],
  ['rage', '😡'], ['angry', '😠'], ['skull', '💀'], ['poop hankey shit', '💩'], ['clown_face clown', '🤡'],
  ['ghost', '👻'], ['alien', '👽'], ['robot_face robot', '🤖'], ['see_no_evil', '🙈'], ['hear_no_evil', '🙉'],
  ['speak_no_evil', '🙊'], ['melting_face', '🫠'], ['zipper_mouth_face', '🤐'],
  ['shushing_face', '🤫'], ['hugging_face hugs', '🤗'], ['smiling_face_with_tear', '🥲'], ['dizzy_face', '😵'],
  // hearts & symbols
  ['heart', '❤️'], ['orange_heart', '🧡'], ['yellow_heart', '💛'], ['green_heart', '💚'], ['blue_heart', '💙'],
  ['purple_heart', '💜'], ['black_heart', '🖤'], ['broken_heart', '💔'], ['sparkling_heart', '💖'],
  ['100', '💯'], ['fire', '🔥'], ['sparkles', '✨'], ['star', '⭐'], ['star2 glowing_star', '🌟'], ['zap', '⚡'],
  ['boom collision', '💥'], ['dizzy', '💫'], ['tada', '🎉'], ['confetti_ball', '🎊'], ['balloon', '🎈'],
  ['gift', '🎁'], ['trophy', '🏆'], ['medal sports_medal', '🏅'], ['first_place_medal', '🥇'], ['crown', '👑'],
  ['gem', '💎'], ['moneybag', '💰'], ['white_check_mark', '✅'], ['heavy_check_mark', '✔️'],
  ['ballot_box_with_check', '☑️'], ['x', '❌'], ['negative_squared_cross_mark', '❎'], ['heavy_multiplication_x', '✖️'],
  ['warning', '⚠️'], ['no_entry', '⛔'], ['no_entry_sign', '🚫'], ['stop_sign octagonal_sign', '🛑'],
  ['question', '❓'], ['grey_question', '❔'], ['exclamation heavy_exclamation_mark', '❗'], ['bangbang', '‼️'],
  ['interrobang', '⁉️'], ['red_circle', '🔴'], ['large_orange_circle orange_circle', '🟠'],
  ['large_yellow_circle yellow_circle', '🟡'], ['large_green_circle green_circle', '🟢'],
  ['large_blue_circle blue_circle', '🔵'], ['white_circle', '⚪'], ['black_circle', '⚫'],
  ['arrow_up', '⬆️'], ['arrow_down', '⬇️'], ['arrow_left', '⬅️'], ['arrow_right', '➡️'], ['arrows_counterclockwise', '🔄'],
  ['repeat', '🔁'], ['recycle', '♻️'], ['heavy_plus_sign', '➕'], ['heavy_minus_sign', '➖'], ['infinity', '♾️'],
  ['new', '🆕'], ['free', '🆓'], ['up', '🆙'], ['cool', '🆒'], ['ok', '🆗'], ['sos', '🆘'], ['information_source', 'ℹ️'],
  ['speech_balloon', '💬'], ['thought_balloon', '💭'], ['bell', '🔔'], ['no_bell', '🔕'], ['loudspeaker', '📢'],
  ['mega', '📣'], ['pushpin', '📌'], ['round_pushpin', '📍'], ['link', '🔗'], ['lock', '🔒'], ['unlock', '🔓'],
  ['key', '🔑'], ['hourglass', '⌛'], ['hourglass_flowing_sand', '⏳'], ['stopwatch', '⏱️'], ['alarm_clock', '⏰'],
  ['calendar', '📆'], ['date', '📅'],
  // work & tools
  ['squirrel chipmunk', '🐿️'], ['rocket', '🚀'], ['ship', '🚢'], ['package', '📦'], ['bug', '🐛'],
  ['beetle lady_beetle', '🐞'], ['wrench', '🔧'], ['hammer', '🔨'], ['hammer_and_wrench', '🛠️'], ['gear', '⚙️'],
  ['nut_and_bolt', '🔩'], ['toolbox', '🧰'], ['construction', '🚧'], ['rotating_light', '🚨'], ['traffic_light vertical_traffic_light', '🚦'],
  ['memo pencil', '📝'], ['pencil2', '✏️'], ['clipboard', '📋'], ['bookmark', '🔖'], ['books', '📚'], ['book open_book', '📖'],
  ['page_facing_up', '📄'], ['file_folder', '📁'], ['open_file_folder', '📂'], ['card_index_dividers', '🗂️'],
  ['chart_with_upwards_trend', '📈'], ['chart_with_downwards_trend', '📉'], ['bar_chart', '📊'],
  ['mag', '🔍'], ['mag_right', '🔎'], ['bulb', '💡'], ['test_tube', '🧪'], ['microscope', '🔬'], ['telescope', '🔭'],
  ['computer', '💻'], ['desktop_computer', '🖥️'], ['keyboard', '⌨️'], ['iphone', '📱'], ['floppy_disk', '💾'],
  ['cd', '💿'], ['electric_plug', '🔌'], ['battery', '🔋'], ['satellite', '📡'], ['email envelope', '📧'],
  ['inbox_tray', '📥'], ['outbox_tray', '📤'], ['mailbox', '📫'], ['scissors', '✂️'], ['paperclip', '📎'],
  ['straight_ruler', '📏'], ['triangular_ruler', '📐'], ['label', '🏷️'], ['broom', '🧹'], ['wastebasket', '🗑️'],
  ['shield', '🛡️'], ['crossed_swords', '⚔️'], ['dart', '🎯'], ['jigsaw puzzle_piece', '🧩'], ['crystal_ball', '🔮'],
  ['magic_wand', '🪄'], ['money_with_wings', '💸'], ['moyai', '🗿'], ['checkered_flag', '🏁'], ['triangular_flag_on_post', '🚩'],
  ['white_flag', '🏳️'], ['zzz', '💤'], ['sweat_drops', '💦'],
  ['dash', '💨'], ['hole', '🕳️'], ['bomb', '💣'], ['ice_cube', '🧊'], ['thread', '🧵'], ['link_chain chains', '⛓️'],
  // nature, food, misc
  ['sunny', '☀️'], ['cloud', '☁️'], ['umbrella', '☔'], ['snowflake', '❄️'], ['rainbow', '🌈'], ['ocean', '🌊'],
  ['earth_americas', '🌎'], ['globe_with_meridians', '🌐'], ['seedling', '🌱'], ['evergreen_tree', '🌲'],
  ['cactus', '🌵'], ['four_leaf_clover', '🍀'], ['fallen_leaf', '🍂'], ['rose', '🌹'], ['sunflower', '🌻'],
  ['snake', '🐍'], ['dragon', '🐉'], ['turtle', '🐢'], ['snail', '🐌'], ['crab', '🦀'], ['octopus', '🐙'],
  ['dog', '🐶'], ['cat', '🐱'], ['fox_face fox', '🦊'], ['unicorn_face unicorn', '🦄'], ['bee honeybee', '🐝'],
  ['owl', '🦉'], ['penguin', '🐧'], ['chicken', '🐔'], ['monkey', '🐒'], ['sloth', '🦥'], ['llama', '🦙'],
  ['coffee', '☕'], ['tea', '🍵'], ['beer', '🍺'], ['beers', '🍻'], ['clinking_glasses', '🥂'], ['wine_glass', '🍷'],
  ['pizza', '🍕'], ['hamburger', '🍔'], ['taco', '🌮'], ['doughnut', '🍩'], ['cookie', '🍪'], ['cake', '🍰'],
  ['birthday', '🎂'], ['popcorn', '🍿'], ['apple', '🍎'], ['banana', '🍌'], ['avocado', '🥑'], ['hot_pepper', '🌶️'],
  ['egg', '🥚'], ['bread', '🍞'], ['cheese', '🧀'], ['icecream', '🍦'], ['lollipop', '🍭'], ['candy', '🍬'],
  ['soccer', '⚽'], ['basketball', '🏀'], ['football', '🏈'], ['8ball', '🎱'], ['video_game', '🎮'], ['game_die', '🎲'],
  ['art', '🎨'], ['musical_note', '🎵'], ['notes', '🎶'], ['headphones', '🎧'], ['microphone', '🎤'], ['movie_camera', '🎥'],
  ['camera', '📷'], ['tv', '📺'], ['house', '🏠'], ['office', '🏢'], ['hospital', '🏥'], ['tent', '⛺'],
  ['car', '🚗'], ['bike', '🚲'], ['airplane', '✈️'], ['train', '🚆'], ['bus', '🚌'], ['anchor', '⚓'],
  ['moon', '🌙'], ['full_moon', '🌕'], ['new_moon', '🌑'], ['comet', '☄️'], ['volcano', '🌋'], ['mountain', '⛰️'],
  ['japanese_ogre', '👹'], ['japanese_goblin', '👺'], ['dragon_face', '🐲'], ['ninja', '🥷'], ['mage', '🧙'],
  ['superhero', '🦸'], ['detective sleuth_or_spy', '🕵️'], ['construction_worker', '👷'], ['technologist', '🧑‍💻'],
];

/** Image emoji (no Unicode glyph): shortcode -> image URL. `:shipit:` is GitHub's squirrel. */
const IMAGES: Record<string, string> = { shipit: shipitPng };

const BY_NAME = new Map<string, string>();
/** Main name per glyph, in table order (for the autocomplete list). */
const NAMES: Array<{ name: string; emoji: string; img?: string; aliases: string[] }> = Object.entries(IMAGES).map(
  ([name, img]) => ({ name, emoji: `:${name}:`, img, aliases: [] }),
);
for (const [names, emoji] of TABLE) {
  const all = names.split(' ');
  for (const n of all) if (!BY_NAME.has(n)) BY_NAME.set(n, emoji);
  NAMES.push({ name: all[0], emoji, aliases: all.slice(1) });
}

/** The emoji for a shortcode (without colons), if known. */
export const emojiFor = (name: string): string | undefined => BY_NAME.get(name.toLowerCase());

/** Replace known `:shortcode:`s in plain text with their emoji; unknown ones stay as typed. */
export function emojify(text: string): string {
  if (!text.includes(':')) return text;
  return text.replace(/:([a-z0-9_+-]+):/gi, (m, name: string) => emojiFor(name) ?? m);
}

/** The image of an image emoji shortcode (without colons), if it is one. */
export const emojiImage = (name: string): string | undefined =>
  Object.hasOwn(IMAGES, name.toLowerCase()) ? IMAGES[name.toLowerCase()] : undefined;

/** Text split around image emoji shortcodes (the rest emojified), for rendering as nodes. */
export function emojiParts(text: string): Array<{ text: string } | { img: string; name: string }> {
  const out: Array<{ text: string } | { img: string; name: string }> = [];
  let last = 0;
  for (const m of text.matchAll(/:([a-z0-9_+-]+):/gi)) {
    const img = emojiImage(m[1]);
    if (!img) continue;
    if (m.index > last) out.push({ text: emojify(text.slice(last, m.index)) });
    out.push({ img, name: m[1].toLowerCase() });
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push({ text: emojify(text.slice(last)) });
  return out;
}

/** `<img>` HTML for an image emoji (for the markdown renderer). */
export const emojiImgHtml = (img: string, name: string): string =>
  `<img class="emoji-img" src="${img}" alt=":${name}:" title=":${name}:">`;

export interface EmojiTrigger {
  /** Index of the `:`. */
  start: number;
  /** Caret position. */
  end: number;
  query: string;
}

/** The `:word` being typed at `caret`: the `:` starts a line or follows whitespace or `(`, and at
 * least two name characters follow it (so `a:b`, times and URLs never trigger it). */
export function emojiTrigger(text: string, caret: number): EmojiTrigger | null {
  if (caret < 3 || caret > text.length) return null;
  let i = caret;
  while (i > 0 && /[a-z0-9_+-]/i.test(text[i - 1])) i--;
  if (i < 1 || text[i - 1] !== ':') return null;
  const colon = i - 1;
  if (colon > 0 && !/[\s(]/.test(text[colon - 1])) return null;
  const query = text.slice(i, caret);
  if (query.length < 2) return null;
  return { start: colon, end: caret, query };
}

export interface EmojiItem {
  name: string;
  /** The glyph, or the `:shortcode:` text of an image emoji. */
  emoji: string;
  img?: string;
  indices: number[];
}

/** Emoji whose name (or an alias) matches `query`, best first: prefix matches, then fuzzy. */
export function filterEmoji(query: string, limit = 8): EmojiItem[] {
  const q = query.toLowerCase();
  const scored: Array<{ item: EmojiItem; score: number; order: number }> = [];
  NAMES.forEach((n, order) => {
    let best: { item: EmojiItem; score: number } | null = null;
    for (const name of [n.name, ...n.aliases]) {
      const prefix = name.startsWith(q);
      const m = prefix ? { score: 1000 - name.length, indices: [...q].map((_, k) => k) } : fuzzyMatch(q, name);
      if (m && (!best || m.score > best.score)) best = { item: { name, emoji: n.emoji, img: n.img, indices: m.indices }, score: m.score };
    }
    if (best) scored.push({ ...best, order });
  });
  scored.sort((a, b) => b.score - a.score || a.order - b.order);
  return scored.slice(0, limit).map((s) => s.item);
}

/** Replace the trigger with the emoji (and a space unless one follows); where the caret goes. */
export function acceptEmoji(text: string, t: EmojiTrigger, emoji: string): { text: string; caret: number } {
  const after = text.slice(t.end);
  const insert = emoji + (after.startsWith(' ') ? '' : ' ');
  return { text: text.slice(0, t.start) + insert + after, caret: t.start + insert.length + (after.startsWith(' ') ? 1 : 0) };
}
