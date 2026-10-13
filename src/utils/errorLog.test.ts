import { describe, it, expect } from "vitest";
import { appendError, ERROR_LOG_LIMIT, ErrorEntry } from "./errorLog";

describe("appendError", () => {
  it("新しいエラーを先頭に追加する", () => {
    const first = appendError([], "a", 1000, 1);
    const second = appendError(first, "b", 2000, 2);
    expect(second.map((e) => e.message)).toEqual(["b", "a"]);
    expect(second[0]).toEqual({ id: 2, at: 2000, message: "b", count: 1 });
  });

  it("直前と同じメッセージは回数と時刻だけ更新する", () => {
    const first = appendError([], "a", 1000, 1);
    const second = appendError(first, "a", 3000, 2);
    expect(second).toEqual([{ id: 1, at: 3000, message: "a", count: 2 }]);
  });

  it("間に別のメッセージを挟んだら別の行にする", () => {
    let entries: ErrorEntry[] = [];
    entries = appendError(entries, "a", 1, 1);
    entries = appendError(entries, "b", 2, 2);
    entries = appendError(entries, "a", 3, 3);
    expect(entries.map((e) => e.message)).toEqual(["a", "b", "a"]);
  });

  it("上限を超えたら古いものから捨てる", () => {
    let entries: ErrorEntry[] = [];
    for (let i = 0; i < ERROR_LOG_LIMIT + 5; i++) {
      entries = appendError(entries, `m${i}`, i, i);
    }
    expect(entries).toHaveLength(ERROR_LOG_LIMIT);
    expect(entries[0].message).toBe(`m${ERROR_LOG_LIMIT + 4}`);
  });
});
