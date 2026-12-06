export interface ParsedCsv {
    headers: string[];
    rows: Record<string, string>[];
}

/**
 * Lightweight RFC-4180 CSV parser for client-side column mapping & preview.
 * Strips UTF-8 BOM, supports quoted fields, escaped quotes (""), and CRLF/LF.
 */
export function parseCsv(rawContent: string): ParsedCsv {
    const content = rawContent.replace(/^\uFEFF/, '');
    const records: string[][] = [];
    let currentRow: string[] = [];
    let currentField = '';
    let inQuotes = false;

    for (let i = 0; i < content.length; i++) {
        const ch = content[i];
        if (inQuotes) {
            if (ch === '"' && content[i + 1] === '"') {
                currentField += '"';
                i++;
            } else if (ch === '"') {
                inQuotes = false;
            } else {
                currentField += ch;
            }
        } else if (ch === '"' && currentField.trim().length === 0) {
            currentField = '';
            inQuotes = true;
        } else if (ch === ',') {
            currentRow.push(currentField.trim());
            currentField = '';
        } else if (ch === '\r') {
            if (content[i + 1] === '\n') i++;
            currentRow.push(currentField.trim());
            if (currentRow.some((cell) => cell.length > 0)) {
                records.push(currentRow);
            }
            currentRow = [];
            currentField = '';
        } else if (ch === '\n') {
            currentRow.push(currentField.trim());
            if (currentRow.some((cell) => cell.length > 0)) {
                records.push(currentRow);
            }
            currentRow = [];
            currentField = '';
        } else {
            currentField += ch;
        }
    }

    if (currentField.length > 0 || currentRow.length > 0) {
        currentRow.push(currentField.trim());
        if (currentRow.some((cell) => cell.length > 0)) {
            records.push(currentRow);
        }
    }

    if (records.length === 0) return { headers: [], rows: [] };

    const usedHeaders = new Set<string>();
    const headers = records[0].map((raw, idx) => {
        const base = raw.trim() || `Column ${idx + 1}`;
        let candidate = base;
        let suffix = 2;
        while (usedHeaders.has(candidate)) {
            candidate = `${base} (${suffix})`;
            suffix++;
        }
        usedHeaders.add(candidate);
        return candidate;
    });
    const rows: Record<string, string>[] = [];
    for (let r = 1; r < records.length; r++) {
        const vals = records[r];
        const obj: Record<string, string> = {};
        for (let c = 0; c < headers.length; c++) {
            obj[headers[c]] = vals[c] ?? '';
        }
        rows.push(obj);
    }

    return { headers, rows };
}

export function triggerBlobDownload(blob: Blob, filename: string): void {
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function parseContentDispositionFilename(header: string | null, fallback: string): string {
    if (!header) return fallback;
    const utf8Match = /filename\*=UTF-8''([^;\s]+)/i.exec(header);
    if (utf8Match?.[1]) {
        try {
            return decodeURIComponent(utf8Match[1]);
        } catch {
            return utf8Match[1];
        }
    }
    const basicMatch = /filename="?([^";\n]+)"?/i.exec(header);
    return basicMatch?.[1]?.trim() || fallback;
}
