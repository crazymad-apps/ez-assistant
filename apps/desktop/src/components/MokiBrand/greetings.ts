export const MOKI_GREETING_POSES = [
  "idle",
  "wave",
  "listen",
  "thinking",
  "present",
  "celebrate",
  "question",
  "sleep",
] as const;

export type MokiCharacterVariant = (typeof MOKI_GREETING_POSES)[number];

export const MOKI_GREETING_SLOGANS = [
  "懂你，也办得到",
  "少一点交代，多一点默契",
  "不必事事交代，也能件件推进",
  "你说重点，Moki 接着办",
  "默契，是懂你下一步",
  "好的配合，不用从头说起",
  "默契，不止于懂你",
  "有事，一起办",
  "你往前想，我搭把手",
  "忙的时候，有个懂你的",
  "事情很多，还好有默契",
] as const;

export type MokiGreeting = Readonly<{
  pose: MokiCharacterVariant;
  slogan: (typeof MOKI_GREETING_SLOGANS)[number];
}>;

function shuffleWithoutLeadingRepeat<T>(
  items: readonly T[],
  avoid?: T,
  random: () => number = Math.random,
): T[] {
  const deck = [...items];
  for (let i = deck.length - 1; i > 0; i -= 1) {
    const j = Math.floor(random() * (i + 1));
    [deck[i], deck[j]] = [deck[j]!, deck[i]!];
  }
  if (avoid !== undefined && deck.length > 1 && deck[0] === avoid) {
    const swapIndex = 1 + Math.floor(random() * (deck.length - 1));
    [deck[0], deck[swapIndex]] = [deck[swapIndex]!, deck[0]!];
  }
  return deck;
}

function drawFromDeck<T>(
  deck: T[],
  pool: readonly T[],
  avoid?: T,
  random: () => number = Math.random,
): T {
  if (deck.length === 0) {
    deck.push(...shuffleWithoutLeadingRepeat(pool, avoid, random));
  }
  if (avoid !== undefined && deck.length > 1 && deck[0] === avoid) {
    const altIndex = deck.findIndex((item) => item !== avoid);
    if (altIndex > 0) {
      [deck[0], deck[altIndex]] = [deck[altIndex]!, deck[0]!];
    }
  }
  const picked = deck.shift();
  if (picked !== undefined && picked !== avoid) {
    return picked;
  }
  deck.length = 0;
  deck.push(...shuffleWithoutLeadingRepeat(pool, avoid, random));
  return deck.shift()!;
}

let pose_deck: MokiCharacterVariant[] = [];
let slogan_deck: (typeof MOKI_GREETING_SLOGANS)[number][] = [];
let last_greeting: MokiGreeting | null = null;

/** 为每次新会话抽取不与上一次重复的 Moki IP 动作与广告语。 */
export function pickNextMokiGreeting(
  previous?: MokiGreeting | null,
  random: () => number = Math.random,
): MokiGreeting {
  const avoid = previous ?? last_greeting;
  const next: MokiGreeting = {
    pose: drawFromDeck(pose_deck, MOKI_GREETING_POSES, avoid?.pose, random),
    slogan: drawFromDeck(slogan_deck, MOKI_GREETING_SLOGANS, avoid?.slogan, random),
  };
  last_greeting = next;
  return next;
}

/** 非 Moki 品牌构建时将标语中的品牌名替换为当前配置的标题，避免透出 Moki 字样。 */
export function formatBrandGreetingSlogan(slogan: string, brand_title: string, is_moki: boolean): string {
  if (is_moki) return slogan;
  return slogan.replaceAll("Moki", brand_title);
}

export function resetMokiGreetingDeck(): void {
  pose_deck = [];
  slogan_deck = [];
  last_greeting = null;
}
