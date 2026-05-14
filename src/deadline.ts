function formatYmd(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

const O = [
  "",
  "一",
  "二",
  "三",
  "四",
  "五",
  "六",
  "七",
  "八",
  "九",
] as const;

/** 日本語読みでの 1〜31 日の漢数字（〇月△日 と一致させるため生成）。 */
function japaneseDayKanji(n: number): string {
  if (n < 1 || n > 31) return "";
  if (n < 10) return O[n]!;
  if (n === 10) return "十";
  if (n < 20) return "十" + O[n % 10]!;
  if (n === 20) return "二十";
  if (n < 30) return "二十" + O[n % 10]!;
  if (n === 30) return "三十";
  return "三十" + O[n % 10]!;
}

/** 最長マッチ優先で日付グループへ使う。「三十一」より「三十」より「三」を後回しにしない。 */
const DAY_ALT = Array.from({ length: 31 }, (_, i) => japaneseDayKanji(i + 1))
  .filter(Boolean)
  .sort((a, b) => b.length - a.length)
  .map((s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
  .join("|");

/** 「十一月」を「十一月」より前に置くために長めの月から。 */
const MONTH_ALT = (
  [
    "十二月",
    "十一月",
    "十月",
    "九月",
    "八月",
    "七月",
    "六月",
    "五月",
    "四月",
    "三月",
    "二月",
    "一月",
  ] as const
)
  .map((s) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
  .join("|");

/** 認識結果で「八月 二十四日」のように区切られることがあるので \s* を挟む。\u3000 は prepare で半角へ寄せる。 */
const KANJI_DATE_RE_STRICT = new RegExp(
  `(${MONTH_ALT})\\s*(${DAY_ALT})\\s*(?:日|にち)`,
  "u"
);

const MONTH_LABEL_TO_NUM: Record<string, number> = {
  一月: 1,
  二月: 2,
  三月: 3,
  四月: 4,
  五月: 5,
  六月: 6,
  七月: 7,
  八月: 8,
  九月: 9,
  十月: 10,
  十一月: 11,
  十二月: 12,
};

const DAY_LABEL_TO_NUM: Record<string, number> = {};
for (let d = 1; d <= 31; d++) {
  DAY_LABEL_TO_NUM[japaneseDayKanji(d)] = d;
}

function nfkcTrim(s: string): string {
  return s.normalize("NFKC").trim();
}

/** 認識テキストに紛れやすい不可視文字を除き、日付抽出の入力を安定させる */
function prepareForDeadlineParse(fullText: string): string {
  return nfkcTrim(
    fullText
      .replace(/[\u200b-\u200d\u2060\ufeff]/g, "")
      .replace(/\u3000/g, " ")
  );
}

type Hit = {
  iso: string;
  /** 本文から取り除く（余白は後で畳める）部分 */
  snippet: string;
};

function isoFromYm(y: number, mo: number, d: number): string | null {
  if (
    mo < 1 ||
    mo > 12 ||
    d < 1 ||
    d > 31
  )
    return null;
  const test = new Date(y, mo - 1, d);
  if (
    test.getFullYear() !== y ||
    test.getMonth() !== mo - 1 ||
    test.getDate() !== d
  ) {
    return null;
  }
  return `${String(y).padStart(4, "0")}-${String(mo).padStart(2, "0")}-${String(d).padStart(2, "0")}`;
}

/** ISO・スラッシュ・「8月24日」など。明日・明後日は後回し。 */
function tryConcreteDatePatterns(t: string): Hit | null {
  const iso = t.match(/\b(\d{4}-\d{2}-\d{2})\b/);
  if (iso)
    return { iso: iso[1], snippet: iso[0] };

  const slashY = t.match(/\b(\d{4})\/(\d{1,2})\/(\d{1,2})\b/);
  if (slashY) {
    const y = parseInt(slashY[1], 10);
    const mo = parseInt(slashY[2], 10);
    const d = parseInt(slashY[3], 10);
    const out = isoFromYm(y, mo, d);
    if (!out) return null;
    return { iso: out, snippet: slashY[0] };
  }

  const slashMd = t.match(/\b(\d{1,2})\s*[\/／]\s*(\d{1,2})\b/);
  if (slashMd) {
    const y = new Date().getFullYear();
    const mo = parseInt(slashMd[1], 10);
    const d = parseInt(slashMd[2], 10);
    const out = isoFromYm(y, mo, d);
    if (!out) return null;
    return { iso: out, snippet: slashMd[0] };
  }

  const jpNum = t.match(/(\d{1,2})\s*月\s*(\d{1,2})(?:日|にち)?/);
  if (jpNum) {
    const y = new Date().getFullYear();
    const mo = parseInt(jpNum[1], 10);
    const d = parseInt(jpNum[2], 10);
    const out = isoFromYm(y, mo, d);
    if (!out) return null;
    return { iso: out, snippet: jpNum[0] };
  }

  return null;
}

function tryRelativeDayPhrase(t: string): Hit | null {
  if (/明日|あした/.test(t)) {
    const dt = new Date();
    dt.setDate(dt.getDate() + 1);
    const snippet = (t.match(/明日|あした/) ?? [""])[0];
    return { iso: formatYmd(dt), snippet };
  }

  if (/明後日|あさって/.test(t)) {
    const dt = new Date();
    dt.setDate(dt.getDate() + 2);
    const snippet =
      (
        /明後日/.exec(t)?.[0] ??
        /あさって/.exec(t)?.[0] ??
        ""
      );
    return { iso: formatYmd(dt), snippet };
  }

  return null;
}

function tryMixedDigitMonthKanjiDay(t: string): Hit | null {
  const re = new RegExp(
    `(\\d{1,2})\\s*月\\s*(${DAY_ALT})\\s*(?:日|にち)`,
    "u"
  );
  const m = re.exec(t);
  if (!m) return null;
  const y = new Date().getFullYear();
  const mo = parseInt(m[1]!, 10);
  const d = DAY_LABEL_TO_NUM[m[2]!];
  if (d == null) return null;
  const out = isoFromYm(y, mo, d);
  if (!out) return null;
  return { iso: out, snippet: m[0] };
}

function tryKanjiDate(t: string): Hit | null {
  const m = KANJI_DATE_RE_STRICT.exec(t);
  if (!m) return null;
  const moStr = m[1]!;
  const dayStr = m[2]!;
  const mo = MONTH_LABEL_TO_NUM[moStr];
  const day = DAY_LABEL_TO_NUM[dayStr];
  if (
    mo == null ||
    day == null
  )
    return null;
  const y = new Date().getFullYear();
  const out = isoFromYm(y, mo, day);
  if (!out) return null;
  return { iso: out, snippet: m[0] };
}

function squashSpaces(s: string): string {
  return s.replace(/\s+/g, " ").trim();
}

/** `<input type="date" value="">` は `yyyy-MM-dd` か無効化。桁欠けなどを許容して正規化する。 */
export function toHtmlDateValue(raw: string | null | undefined): string {
  if (raw == null) return "";
  const s = nfkcTrim(raw);
  if (!s) return "";
  const m = s.match(/^(\d{4})[./-](\d{1,2})[./-](\d{1,2})/);
  if (!m) return "";
  const y = parseInt(m[1], 10);
  const mo = parseInt(m[2], 10);
  const d = parseInt(m[3], 10);
  return isoFromYm(y, mo, d) ?? "";
}

/**
 * 本文から期限（YYYY-MM-DD）を1つ取り、その部分をメモ本文から外す。
 * 音声認識で「八月二十四日」のように読まれた場合も、期限列だけに落とす。
 */
export function extractDeadlineFromTextNormalized(fullText: string): {
  deadline: string | null;
  /** 画面上のメイン本文・プレビュー用（余分な空白は畳んだもの） */
  bodyText: string;
} {
  const t = prepareForDeadlineParse(fullText);
  if (!t) return { deadline: null, bodyText: "" };

  let hit =
    tryConcreteDatePatterns(t) ??
    tryMixedDigitMonthKanjiDay(t) ??
    tryKanjiDate(t) ??
    tryRelativeDayPhrase(t);

  let bodyText = t;
  if (hit?.snippet && hit.snippet.length > 0) {
    bodyText = squashSpaces(bodyText.replace(hit.snippet, " "));
    if (/^(明日|あした|明後日|あさって)$/.test(bodyText.trim())) {
      bodyText = "";
    }
  }

  if (!hit?.iso) return { deadline: null, bodyText: squashSpaces(t) };

  return {
    deadline: hit.iso,
    bodyText,
  };
}

/** 単に期限だけ取りたいとき（後方互換・テスト用途）。 */
export function extractDeadlineFromText(text: string): string | null {
  const n = prepareForDeadlineParse(text);
  const h =
    tryConcreteDatePatterns(n) ??
    tryMixedDigitMonthKanjiDay(n) ??
    tryKanjiDate(n) ??
    tryRelativeDayPhrase(n);
  return h?.iso ?? null;
}
