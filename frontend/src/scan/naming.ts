function calendarDate(year: number, month: number, day: number) {
  if (year < 1900 || year > 2099) return null;
  const date = new Date(Date.UTC(year, month - 1, day));
  if (date.getUTCMonth() !== month - 1 || date.getUTCDate() !== day) return null;
  return date.toISOString().slice(0, 10);
}

const locales = new Map([
  ['eng', 'en'],
  ['deu', 'de'],
  ['fra', 'fr'],
  ['ita', 'it'],
  ['spa', 'es'],
]);

function monthNames(languages: string[]) {
  const names = new Map<string, number>();
  for (const language of languages) {
    const locale = locales.get(language);
    if (!locale) continue;
    for (const month of ['long', 'short'] as const) {
      const format = new Intl.DateTimeFormat(locale, {month, timeZone: 'UTC'});
      for (let i = 0; i < 12; i++) {
        const name = format
          .format(Date.UTC(2000, i, 1))
          .toLowerCase()
          .replace(/\.$/, '');
        names.set(name, i + 1);
      }
    }
  }
  return names;
}

const numeric = /\b(\d{4}|\d{1,2})([./-])(\d{1,2})\2(\d{4}|\d{1,2})\b/g;
const written =
  /(?:\b(\d{1,2})\.?\s+(?:de\s+)?(\p{L}+)\.?\s+(?:de\s+)?|(?<!\p{L})(\p{L}+)\.?\s+(\d{1,2}),?\s+)(\d{4})\b/giu;

// In a range like 1–15 December 2026, only the second endpoint has a
// year. Don't mistake that endpoint for a single document date.
function inRange(line: string, match: RegExpMatchArray) {
  const start = match.index!;
  if (/^\d{4}/.test(match[0])) {
    const after = line.slice(start + match[0].length);
    return /^\s*(?:[-–—]|to|bis|au)\s*\d{1,2}[./]\d{1,2}\b/i.test(after);
  }
  return /\b\d{1,2}\.?\s*(?:[-–—]|to|bis|au)\s*$/i.test(line.slice(0, start));
}

// Field values in an invoice header can look like headings after removing
// punctuation and dates. Reject the labels before ranking document types.
const field =
  /^(?:date|datum|page|total|phone|tel|address|due date|sort code|bill to|ship to|(?:account|customer|invoice|statement) (?:no|number|id|ref|reference)|(?:invoice|statement) date|rechnungsnummer|kundennummer)\b/i;

export function suggestedName(lines: string[], languages = ['eng']) {
  const months = monthNames(languages);
  const dates = new Set<string>();
  const titles: string[] = [];
  for (const [index, raw] of lines.entries()) {
    const line = raw.normalize('NFKC').replace(/\p{Default_Ignorable_Code_Point}/gu, ' ');
    // Ignore unrelated triples like sort codes. For an ambiguous date,
    // record both interpretations so neither can win.
    for (const match of line.matchAll(numeric)) {
      const [, first, separator, middle, last] = match;
      const yearFirst = first.length === 4;
      if (yearFirst === (last.length === 4)) continue;
      const year = Number(yearFirst ? first : last);
      const day = Number(yearFirst ? last : first);
      const month = Number(middle);
      const date = calendarDate(year, month, day);
      const alternate = !yearFirst && separator !== '.' ? calendarDate(year, day, month) : null;
      if (!date && !alternate) continue;
      if (inRange(line, match)) return null;
      if (date) dates.add(date);
      if (alternate) dates.add(alternate);
    }
    let heading = line;
    for (const match of line.matchAll(written)) {
      const [text, day, name, leadingName, trailingDay, year] = match;
      const month = months.get((name ?? leadingName).toLowerCase());
      if (!month) continue;
      const date = calendarDate(Number(year), month, Number(day ?? trailingDay));
      if (!date) continue;
      if (inRange(line, match)) return null;
      dates.add(date);
      heading = heading.replace(text, ' ');
    }
    if (index >= 5 || /[@=#]|https?:|www\.|\b\d{1,2}:\d{2}\b/i.test(line)) continue;
    const title = heading
      .replace(numeric, ' ')
      .replace(/[^\p{L}\p{M}\p{N} '&-]+/gu, ' ')
      .replace(/^[^\p{L}\p{N}]+|[^\p{L}\p{M}\p{N}]+$/gu, '')
      .replace(/ +/g, ' ')
      .replace(
        /(?:^| )(?:(?:invoice |statement |due )?date|dated|datum|rechnungsdatum|vom|du|of)$/i,
        '',
      );
    if (
      (title.match(/\p{L}/gu)?.length ?? 0) < 4 ||
      field.test(title) ||
      /\d{4}/.test(title) ||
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
