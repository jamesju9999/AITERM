import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { attachImeCaret } from "./imeCaret";

function setup(existing = "") {
  const element = document.createElement("div");
  const ta = document.createElement("textarea");
  const view = document.createElement("div");
  view.className = "composition-view";
  element.append(ta, view);
  document.body.append(element);
  ta.value = existing;
  // xterm 自己的 handler：每次都把預覽重設成純文字
  ta.addEventListener("compositionupdate", (e) => { view.textContent = e.data; });
  const detach = attachImeCaret({ textarea: ta, element });
  ta.dispatchEvent(new CompositionEvent("compositionstart"));
  const compose = (data: string, from: number, to = from) => {
    ta.dispatchEvent(new CompositionEvent("compositionupdate", { data }));
    ta.value = existing + data;
    ta.setSelectionRange(existing.length + from, existing.length + to);
    ta.dispatchEvent(new Event("input"));
  };
  const beforeCaret = () => view.querySelector(".aiterm-ime-caret")?.previousElementSibling?.textContent;
  return { ta, view, detach, compose, beforeCaret };
}

describe("attachImeCaret", () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); document.body.replaceChildren(); });

  it("在游標所在的字之間畫出游標，文字內容不變", () => {
    const s = setup();
    s.compose("中文輸入", 2);
    expect(s.beforeCaret()).toBe("中文");
    expect(s.view.textContent).toBe("中文輸入");
  });

  it("textarea 有先前殘留的文字時，位置要扣掉那一段", () => {
    const s = setup("abc");
    s.compose("中文輸入", 1);
    expect(s.beforeCaret()).toBe("中");
  });

  it("只按左右鍵、文字沒變時游標跟著移動", () => {
    const s = setup();
    s.compose("中文輸入", 4);
    expect(s.beforeCaret()).toBe("中文輸入");
    s.ta.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft" }));
    s.ta.setSelectionRange(3, 3);
    vi.runAllTimers();
    expect(s.beforeCaret()).toBe("中文輸");
  });

  it("輸入法有選取範圍時反白那幾個字、不畫游標", () => {
    const s = setup();
    s.compose("中文輸入", 2, 4);
    expect(s.view.querySelector(".aiterm-ime-selected")?.textContent).toBe("輸入");
    expect(s.view.querySelector(".aiterm-ime-caret")).toBeNull();
    expect(s.view.textContent).toBe("中文輸入");
  });

  it("textarea 還沒跟上組字文字時只畫底線，不畫可能指錯的游標", () => {
    const s = setup();
    s.ta.dispatchEvent(new CompositionEvent("compositionupdate", { data: "中" }));
    expect(s.view.querySelector(".aiterm-ime-text")?.textContent).toBe("中");
    expect(s.view.querySelector(".aiterm-ime-caret")).toBeNull();
  });

  it("組字結束與解除之後不再動預覽", () => {
    const s = setup();
    s.compose("中文", 1);
    s.ta.dispatchEvent(new CompositionEvent("compositionend", { data: "中文" }));
    s.view.textContent = "x";
    s.ta.dispatchEvent(new Event("input"));
    vi.runAllTimers();
    expect(s.view.textContent).toBe("x");
    s.detach();
    s.ta.dispatchEvent(new CompositionEvent("compositionstart"));
    s.compose("中", 1);
    expect(s.view.querySelector("span")).toBeNull();
  });
});
