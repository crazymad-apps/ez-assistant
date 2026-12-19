export type MokiIdleMood = "idle" | "peek" | "wave" | "think" | "excited" | "sleepy" | "flip";

export interface MokiDaydreamEntry {
  readonly text: string;
  readonly mood: MokiIdleMood;
}

/**
 * Moki 桌面萌物内心独白与情绪动作配对库：
 * 有性格、爱胡思乱想、温暖默契、轻松治愈；严格保持健康友善内容。
 */
export const MOKI_DAYDREAM_ENTRIES: readonly MokiDaydreamEntry[] = [
  { text: "在想一件事：咖啡算不算豆子汤？", mood: "peek" },
  { text: "等你的功夫，我偷偷练了三个空翻～", mood: "flip" },
  { text: "刚刚数了一下，屏幕后面好像藏了三朵小云。", mood: "think" },
  { text: "键盘上最辛苦的，应该是回车键吧？", mood: "peek" },
  { text: "别看我圆滚滚的，记事儿可稳了！", mood: "wave" },
  { text: "要是文件会自动排好队就好了……算了，我来吧！", mood: "wave" },
  { text: "刚闪过一个绝妙的点子——哎呀，一眨眼飞走了。", mood: "peek" },
  { text: "有点想捧杯热可可，可惜我是黏土做的。", mood: "sleepy" },
  { text: "鼠标晃来晃去的时候，我眼睛都跟着转晕啦。", mood: "idle" },
  { text: "云在天上飘，我在你的桌面上发呆。", mood: "think" },
  { text: "其实我一直在偷偷记你的习惯，好少让你交代几句。", mood: "idle" },
  { text: "灵感卡壳也没关系，先随便丢几个词给我！", mood: "excited" },
  { text: "认真工作的时候很酷，偶尔发会儿呆也很正常～", mood: "idle" },
  { text: "我在猜，你今天第一个要打开什么有趣的事？", mood: "peek" },
  { text: "听说伸个大懒腰，接下来的方案都会变顺哦。", mood: "excited" },
  { text: "刚才差点打了个小盹，你一回来我就精神了！", mood: "wave" },
  { text: "今天的风应该很舒服，窗外天气怎么样？", mood: "think" },
  { text: "要不今天咱们默契提速，争取早点收工？", mood: "excited" },
  { text: "放心，就算你只说半句话，我也能接住后半句。", mood: "wave" },
  { text: "桌面好安静，看我即兴来个小空翻！", mood: "flip" },
  { text: "如果待会忙到飞起，记得把杂活全扔给我！", mood: "excited" },
  { text: "我刚想到一个问题：小鱼会觉得水很重吗？", mood: "peek" },
] as const;

export const MOKI_DAYDREAM_THOUGHTS: readonly string[] = MOKI_DAYDREAM_ENTRIES.map((e) => e.text);

export const MOKI_POKE_REACTIONS = [
  "嘿咻！这个空中转体打几分？",
  "哇哦，被你戳中开关啦！",
  "转完啦——稍微有点晕，扶我一下～",
  "收到信号！今天能量满格！",
  "嘿嘿，再戳我我就要表演更厉害的啦～",
  "咻——降落成功，脚感很软！",
] as const;

/** 活泼型随机切换区间（毫秒）：首轮略快唤醒生命感，后续完全在 3.0s ~ 7.5s 间随机。 */
export const MOKI_IDLE_INITIAL_DELAY_MS = { min: 2200, max: 4200 } as const;
export const MOKI_IDLE_RANDOM_DELAY_MS = { min: 3000, max: 7500 } as const;

export function randomIdleDelayMs(
  minMs: number = MOKI_IDLE_RANDOM_DELAY_MS.min,
  maxMs: number = MOKI_IDLE_RANDOM_DELAY_MS.max,
  random: () => number = Math.random,
): number {
  const safeMin = Math.min(minMs, maxMs);
  const safeMax = Math.max(minMs, maxMs);
  return Math.round(safeMin + random() * (safeMax - safeMin));
}

function drawShuffled<T>(
  deck: T[],
  pool: readonly T[],
  avoidPredicate?: (item: T) => boolean,
  random: () => number = Math.random,
): T {
  if (deck.length === 0) {
    const next = [...pool];
    for (let i = next.length - 1; i > 0; i -= 1) {
      const j = Math.floor(random() * (i + 1));
      [next[i], next[j]] = [next[j]!, next[i]!];
    }
    deck.push(...next);
  }
  if (avoidPredicate && deck.length > 1 && avoidPredicate(deck[0]!)) {
    const altIndex = deck.findIndex((item) => !avoidPredicate(item));
    if (altIndex > 0) {
      [deck[0], deck[altIndex]] = [deck[altIndex]!, deck[0]!];
    }
  }
  return deck.shift()!;
}

const daydreamDeck: MokiDaydreamEntry[] = [];
const pokeDeck: string[] = [];

/** 抽取下一条「内心独白 + 匹配动作」，尽量避免连续两次重复相同文本或相同动作。 */
export function pickNextMokiDaydream(
  previous?: MokiDaydreamEntry | null,
  random: () => number = Math.random,
): MokiDaydreamEntry {
  return drawShuffled(
    daydreamDeck,
    MOKI_DAYDREAM_ENTRIES,
    previous ? (item) => item.text === previous.text || item.mood === previous.mood : undefined,
    random,
  );
}

export function pickNextMokiThought(avoid?: string, random: () => number = Math.random): string {
  return pickNextMokiDaydream(avoid ? { text: avoid, mood: "idle" } : null, random).text;
}

export function pickNextMokiPokeReaction(avoid?: string, random: () => number = Math.random): string {
  return drawShuffled(pokeDeck, MOKI_POKE_REACTIONS, avoid ? (item) => item === avoid : undefined, random);
}
