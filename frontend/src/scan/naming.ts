// Accept year-first dates and unambiguous local dates. A slash alone
// doesn't tell us whether 03/04 means March or April.
function dateOf(match: RegExpMatchArray) {
  const [, first, separator, middle, last] = match;
  const yearFirst = first.length === 4;
  if (yearFirst === (last.length === 4)) return null;
  const year = Number(yearFirst ? first : last);
  let month = Number(middle);
  let day = Number(yearFirst ? last : first);
  if (!yearFirst && separator !== '.') {
    if (month <= 12 && day <= 12 && month !== day) return null;
    if (month > 12) [day, month] = [month, day];
  }
  if (year < 1900 || year > 2099) return null;
  const date = new Date(Date.UTC(year, month - 1, day));
  if (date.getUTCMonth() !== month - 1 || date.getUTCDate() !== day) return null;
  return date.toISOString().slice(0, 10);
}

export function suggestedName(lines: string[]) {
  const dates = new Set<string>();
  const titles: string[] = [];
  for (const [index, raw] of lines.entries()) {
    const line = raw.normalize('NFKC');
    const matches = [...line.matchAll(/\b(\d{4}|\d{1,2})([./-])(\d{1,2})\2(\d{4}|\d{1,2})\b/g)];
    for (const match of matches) {
      const date = dateOf(match);
      if (!date) return null;
      dates.add(date);
    }
    if (index >= 5 || /[@=]|https?:|www\./i.test(line)) continue;
    const title = (matches.length ? line.replace(matches[0][0], ' ') : line)
      .replace(/[^\p{L}\p{M}\p{N} '&-]+/gu, ' ')
      .replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{M}\p{N}]+$/gu, '')
      .replace(/ +/g, ' ');
    if (
      (title.match(/\p{L}/gu)?.length ?? 0) < 4 ||
      /\d{4}|^(date|datum|page|total|phone|tel|address|due date)\b/i.test(title) ||
      title.split(' ').length > 9 ||
      new TextEncoder().encode(title).length > 180
    )
      continue;
    titles.push(title);
  }
  if (dates.size !== 1 || !titles.length) return null;
  // Prefer a document heading over a company name above it.
  const title =
    titles.find((t) =>
      /\b(invoice|statement|receipt|report|agreement|rechnung|quittung|facture|fattura|factura)\b/i.test(
        t,
      ),
    ) ?? titles[0];
  return `${[...dates][0]} ${title}.pdf`;
}
