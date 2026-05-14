function formatYmd(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

/** 本文から期限っぽい表現を1つだけ拾う（漏れても手入力で可）。 */
export function extractDeadlineFromText(text: string): string | null {
  const t = text.trim();
  if (!t) return null;

  const iso = t.match(/\b(\d{4}-\d{2}-\d{2})\b/);
  if (iso) return iso[1];

  const slash = t.match(/\b(\d{4})\/(\d{1,2})\/(\d{1,2})\b/);
  if (slash) {
    const y = slash[1];
    const mo = String(slash[2]).padStart(2, "0");
    const d = String(slash[3]).padStart(2, "0");
    return `${y}-${mo}-${d}`;
  }

  const jp = t.match(/(\d{1,2})月(\d{1,2})日/);
  if (jp) {
    const y = new Date().getFullYear();
    const mo = String(parseInt(jp[1], 10)).padStart(2, "0");
    const d = String(parseInt(jp[2], 10)).padStart(2, "0");
    return `${y}-${mo}-${d}`;
  }

  if (/明日|あした/.test(t)) {
    const dt = new Date();
    dt.setDate(dt.getDate() + 1);
    return formatYmd(dt);
  }

  if (/明後日|あさって/.test(t)) {
    const dt = new Date();
    dt.setDate(dt.getDate() + 2);
    return formatYmd(dt);
  }

  return null;
}
