import { describe, it, expect } from "vitest";
import { joinConnectionName, splitConnectionName } from "./connectionName";

describe("joinConnectionName", () => {
  it("階層名を / で連結する", () => {
    expect(joinConnectionName(["dev", "ccc", "work"])).toBe("dev/ccc/work");
  });

  it("空の階層は (未設定) で埋める", () => {
    expect(joinConnectionName(["dev", " ", "work"])).toBe("dev/(未設定)/work");
  });
});

describe("splitConnectionName", () => {
  it("連結名を階層に分解する", () => {
    expect(splitConnectionName("dev/ccc/work")).toEqual(["dev", "ccc", "work"]);
  });

  it("区切りを含まない名前は 1 要素", () => {
    expect(splitConnectionName("dev-host:ccc")).toEqual(["dev-host:ccc"]);
  });

  it("先頭・末尾・連続の区切りを含む名前は分解しない", () => {
    expect(splitConnectionName("/tmp")).toEqual(["/tmp"]);
    expect(splitConnectionName("a//b")).toEqual(["a//b"]);
  });
});
