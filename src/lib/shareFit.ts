import { FitAddon } from "@xterm/addon-fit";
import type { Terminal } from "@xterm/xterm";

export interface TermSize {
  cols: number;
  rows: number;
}

interface Px {
  width: number;
  height: number;
}

const MIN_FONT = 5;
const MAX_FONT = 40;
/** xterm 捲軸占用的寬度。 */
const SCROLLBAR_PX = 15;

/** 一個字元格的大小；還沒量到時是 null。xterm 沒有公開這個值。 */
export function cellSize(term: Terminal | null): Px | null {
  const cell = (term as unknown as {
    _core?: { _renderService?: { dimensions?: { css?: { cell?: Partial<Px> } } } };
  } | null)?._core?._renderService?.dimensions?.css?.cell;
  return cell?.width && cell?.height ? { width: cell.width, height: cell.height } : null;
}

/** 這塊空間容得下幾欄幾列。空間還沒排版好（隱藏中）時是 null。 */
export function sizeForBox(box: Px, cell: Px): TermSize | null {
  const cols = Math.floor((box.width - SCROLLBAR_PX) / cell.width);
  const rows = Math.floor(box.height / cell.height);
  return cols >= 20 && rows >= 5 ? { cols: Math.min(cols, 500), rows: Math.min(rows, 300) } : null;
}

/** 讓 `size` 的完整內容剛好放進這塊空間的字級。`cell` 是 `font` 字級時量到的。 */
export function fontForBox(box: Px, cell: Px, font: number, size: TermSize): number {
  const scale = Math.min(
    (box.width - SCROLLBAR_PX) / (size.cols * cell.width),
    box.height / (size.rows * cell.height),
  );
  return Math.min(MAX_FONT, Math.max(MIN_FONT, Math.floor(font * scale * 2) / 2));
}

/**
 * 分享的對方可以決定大小的 `FitAddon`。
 *
 * 平常跟 `FitAddon` 一樣。對方在決定大小時，`fit()` 改成維持對方的欄列，並把字
 * 縮小到這個視窗放得下。所有呼叫 `fit()` 的地方都不必知道這件事。
 */
export class ShareFitAddon extends FitAddon {
  private term: Terminal | null = null;
  private viewer: TermSize | null = null;
  /** 使用者設定的字級，以及我們縮小後的字級（沒有縮小時是 null）。 */
  private font = 0;
  private shrunk: number | null = null;

  activate(term: Terminal): void {
    super.activate(term);
    this.term = term;
  }

  /** 使用者在設定裡改了字級。不能用目前字級猜：可能剛好跟縮小後的一樣。 */
  setFontSize(size: number): void {
    if (this.term) this.term.options.fontSize = size;
    this.shrunk = null;
    this.fit();
  }

  /** 對方要求的大小；null＝恢復成這個視窗的大小。 */
  setViewerSize(size: TermSize | null): void {
    this.viewer = size;
    this.fit();
  }

  fit(): void {
    const term = this.term;
    if (!term || (!this.viewer && this.shrunk === null)) {
      super.fit();
      return;
    }
    if (this.shrunk === null) this.font = term.options.fontSize ?? 14;
    term.options.fontSize = this.font;
    this.shrunk = null;
    if (!this.viewer) {
      super.fit();
      return;
    }
    const room = this.proposeDimensions();
    if (room && room.cols > 0 && room.rows > 0) {
      const scale = Math.min(1, room.cols / this.viewer.cols, room.rows / this.viewer.rows);
      const size = Math.max(MIN_FONT, Math.floor(this.font * scale * 2) / 2);
      term.options.fontSize = size;
      this.shrunk = size;
    } else {
      this.shrunk = this.font;
    }
    if (term.cols !== this.viewer.cols || term.rows !== this.viewer.rows) {
      term.resize(this.viewer.cols, this.viewer.rows);
    }
  }
}
