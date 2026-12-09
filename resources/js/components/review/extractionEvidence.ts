import type { JsonValue } from '@/types/books';

export type NormalizedBBox = [number, number, number, number];

export type BboxEvidence =
    | { status: 'valid'; bbox: NormalizedBBox }
    | { status: 'missing' }
    | { status: 'invalid'; reason: string };

export function normalizedBBoxEvidence(value: JsonValue | null | undefined): BboxEvidence {
    if (value === null || value === undefined) return { status: 'missing' };
    if (!Array.isArray(value) || value.length !== 4) {
        return { status: 'invalid', reason: 'Bounding box is not a four-value array.' };
    }
    const numbers = value.map((entry) => (typeof entry === 'number' && Number.isInteger(entry) ? entry : Number.NaN));
    if (numbers.some((entry) => Number.isNaN(entry))) {
        return { status: 'invalid', reason: 'Bounding box contains a non-integer or non-numeric coordinate.' };
    }
    const [ymin, xmin, ymax, xmax] = numbers as NormalizedBBox;
    if (![ymin, xmin, ymax, xmax].every((entry) => entry >= 0 && entry <= 1000)) {
        return { status: 'invalid', reason: 'Bounding box coordinates are outside the normalized 0–1000 page range.' };
    }
    if (ymin >= ymax || xmin >= xmax) {
        return { status: 'invalid', reason: 'Bounding box has zero or negative width/height.' };
    }
    return { status: 'valid', bbox: [ymin, xmin, ymax, xmax] };
}

export function bboxOverlayStyle(bbox: NormalizedBBox): {
    left: string;
    top: string;
    width: string;
    height: string;
} {
    const [ymin, xmin, ymax, xmax] = bbox;
    return {
        left: `${xmin / 10}%`,
        top: `${ymin / 10}%`,
        width: `${(xmax - xmin) / 10}%`,
        height: `${(ymax - ymin) / 10}%`,
    };
}

export function extractionLineFlags(rawPayload: Record<string, JsonValue> | null | undefined): string[] {
    const flags = rawPayload?.flags;
    return Array.isArray(flags) ? flags.filter((flag): flag is string => typeof flag === 'string') : [];
}

export function numericConfidence(value: string | null | undefined): number | null {
    if (!value) return null;
    const confidence = Number(value);
    return Number.isFinite(confidence) ? confidence : null;
}

export function hasFinalNormalizedPageContract(value: JsonValue | null | undefined): boolean {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
    const record = value as Record<string, JsonValue>;
    return record.coordinate_space === 'final_normalized_page_1000' && record.normalization_version === 1;
}

export function hasRenderedPngPageContract(value: JsonValue | null | undefined): boolean {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
    const record = value as Record<string, JsonValue>;
    return hasFinalNormalizedPageContract(record) && record.semantic_input_mode === 'rendered_png';
}

export type ExtractionProvenancePanelState = 'manual' | 'loading' | 'unavailable' | 'present';

export function extractionProvenancePanelState(
    hasExtractionId: boolean,
    hasProvenance: boolean,
    provenanceLoading: boolean,
): ExtractionProvenancePanelState {
    if (!hasExtractionId) return 'manual';
    if (provenanceLoading) return 'loading';
    if (!hasProvenance) return 'unavailable';
    return 'present';
}

export function extractionPageModelClaims(
    pages: Array<{ page_index?: number; model?: string | null }> | null | undefined,
): string | null {
    if (!pages || pages.length === 0) return null;
    return pages
        .map((page, index) => {
            const label = page.page_index === undefined ? `Page evidence ${index + 1}` : `Page ${page.page_index + 1}`;
            return `${label}: ${page.model?.trim() || 'unavailable'}`;
        })
        .join('; ');
}
