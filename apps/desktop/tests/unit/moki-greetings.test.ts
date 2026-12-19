import { beforeEach, describe, expect, it } from "vitest";
import {
  MOKI_GREETING_POSES,
  MOKI_GREETING_SLOGANS,
  pickNextMokiGreeting,
  resetMokiGreetingDeck,
} from "../../src/components/MokiBrand";

describe("Moki new-session greeting rotation", () => {
  beforeEach(() => {
    resetMokiGreetingDeck();
  });

  it("never repeats the pose or slogan back-to-back across full deck cycles", () => {
    const seenPoses = new Set<string>();
    const seenSlogans = new Set<string>();
    let previous = pickNextMokiGreeting();
    seenPoses.add(previous.pose);
    seenSlogans.add(previous.slogan);

    for (let i = 0; i < 40; i += 1) {
      const next = pickNextMokiGreeting(previous);
      expect(next.pose).not.toBe(previous.pose);
      expect(next.slogan).not.toBe(previous.slogan);
      seenPoses.add(next.pose);
      seenSlogans.add(next.slogan);
      previous = next;
    }

    expect(seenPoses.size).toBe(MOKI_GREETING_POSES.length);
    expect(seenSlogans.size).toBe(MOKI_GREETING_SLOGANS.length);
  });

  it("covers all 8 poses and all 11 brand slogans before repeating in a cycle", () => {
    const firstEightPoses = new Set<string>();
    const firstElevenSlogans = new Set<string>();
    for (let i = 0; i < 11; i += 1) {
      const greeting = pickNextMokiGreeting();
      if (i < 8) firstEightPoses.add(greeting.pose);
      firstElevenSlogans.add(greeting.slogan);
    }
    expect(firstEightPoses.size).toBe(8);
    expect(firstElevenSlogans.size).toBe(11);
  });
});
