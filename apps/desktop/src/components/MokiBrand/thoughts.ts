/**
 * Moki 桌面萌物内心独白与互动台词库：
 * 有性格、爱胡思乱想、温暖默契、轻松治愈；严格保持健康友善内容。
 */
export const MOKI_DAYDREAM_THOUGHTS = [
  "在想一件事：咖啡算不算豆子汤？",
  "等你的功夫，我偷偷练了三个空翻～",
  "刚刚数了一下，屏幕后面好像藏了三朵小云。",
  "键盘上最辛苦的，应该是回车键吧？",
  "别看我圆滚滚的，记事儿可稳了！",
  "要是文件会自动排好队就好了……算了，我来吧！",
  "刚闪过一个绝妙的点子——哎呀，一眨眼飞走了。",
  "有点想捧杯热可可，可惜我是黏土做的。",
  "鼠标晃来晃去的时候，我眼睛都跟着转晕啦。",
  "云在天上飘，我在你的桌面上发呆。",
  "其实我一直在偷偷记你的习惯，好少让你交代几句。",
  "灵感卡壳也没关系，先随便丢几个词给我！",
  "认真工作的时候很酷，偶尔发会儿呆也很正常～",
  "我在猜，你今天第一个要打开什么有趣的事？",
  "听说伸个大懒腰，接下来的方案都会变顺哦。",
  "刚才差点打了个小盹，你一回来我就精神了！",
  "今天的风应该很舒服，窗外天气怎么样？",
  "要不今天咱们默契提速，争取早点收工？",
  "放心，就算你只说半句话，我也能接住后半句。",
  "桌面好安静，要不要点我一下看我翻跟头？",
  "如果待会忙到飞起，记得把杂活全扔给我！",
  "我刚想到一个问题：小鱼会觉得水很重吗？",
] as const;

export const MOKI_POKE_REACTIONS = [
  "嘿咻！这个空中转体打几分？",
  "哇哦，被你戳中开关啦！",
  "转完啦——稍微有点晕，扶我一下～",
  "收到信号！今天能量满格！",
  "嘿嘿，再戳我我就要表演更厉害的啦～",
  "咻——降落成功，脚感很软！",
] as const;

function drawShuffled<T>(deck: T[], pool: readonly T[], avoid?: T, random: () => number = Math.random): T {
  if (deck.length === 0) {
    const next = [...pool];
    for (let i = next.length - 1; i > 0; i -= 1) {
      const j = Math.floor(random() * (i + 1));
      [next[i], next[j]] = [next[j]!, next[i]!];
    }
    if (avoid !== undefined && next.length > 1 && next[0] === avoid) {
      const swap = 1 + Math.floor(random() * (next.length - 1));
      [next[0], next[swap]] = [next[swap]!, next[0]!];
    }
    deck.push(...next);
  }
  const picked = deck.shift()!;
  if (avoid !== undefined && picked === avoid && deck.length > 0) {
    deck.push(picked);
    return deck.shift()!;
  }
  return picked;
}

const thoughtDeck: string[] = [];
const pokeDeck: string[] = [];

export function pickNextMokiThought(avoid?: string, random: () => number = Math.random): string {
  return drawShuffled(thoughtDeck, MOKI_DAYDREAM_THOUGHTS, avoid, random);
}

export function pickNextMokiPokeReaction(avoid?: string, random: () => number = Math.random): string {
  return drawShuffled(pokeDeck, MOKI_POKE_REACTIONS, avoid, random);
}
