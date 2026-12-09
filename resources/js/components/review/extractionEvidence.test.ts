import { describe, expect, it } from 'vitest';
import {
    bboxOverlayStyle,
    extractionLineFlags,
    hasFinalNormalizedPageContract,
    hasRenderedPngPageContract,
    extractionPageModelClaims,
    extractionProvenancePanelState,
    normalizedBBoxEvidence,
} from './extractionEvidence';

describe('normalizedBBoxEvidence', () => {
    it('accepts an ordered normalized page bbox', () => {
        expect(normalizedBBoxEvidence([120, 40, 160, 960])).toEqual({ status: 'valid', bbox: [120, 40, 160, 960] });
    });

    it('distinguishes missing evidence from malformed evidence', () => {
        expect(normalizedBBoxEvidence(null)).toEqual({ status: 'missing' });
        expect(normalizedBBoxEvidence([120, 40, 160]).status).toBe('invalid');
        expect(normalizedBBoxEvidence([120, 40, 160, 'bad']).status).toBe('invalid');
    });

    it('rejects out-of-range and inverted boxes', () => {
        expect(normalizedBBoxEvidence([-1, 40, 160, 960]).status).toBe('invalid');
        expect(normalizedBBoxEvidence([120, 40, 120, 960]).status).toBe('invalid');
        expect(normalizedBBoxEvidence([1.5, 40, 160, 960]).status).toBe('invalid');
        expect(normalizedBBoxEvidence([120, 900, 160, 800]).status).toBe('invalid');
    });
});

describe('bboxOverlayStyle', () => {
    it('maps normalized 0..1000 coordinates to percentage layout without aspect distortion', () => {
        expect(bboxOverlayStyle([120, 40, 160, 960])).toEqual({
            left: '4%',
            top: '12%',
            width: '92%',
            height: '4%',
        });
    });
});

describe('extractionLineFlags', () => {
    it('returns only persisted string flags', () => {
        expect(extractionLineFlags({ flags: ['bbox_invalid', 3, 'line_conflict'] })).toEqual([
            'bbox_invalid',
            'line_conflict',
        ]);
        expect(extractionLineFlags(null)).toEqual([]);
    });
});

describe('hasFinalNormalizedPageContract', () => {
    it('accepts only the exact normalized page coordinate contract', () => {
        expect(
            hasFinalNormalizedPageContract({
                coordinate_space: 'final_normalized_page_1000',
                normalization_version: 1,
            }),
        ).toBe(true);
        expect(
            hasFinalNormalizedPageContract({
                coordinate_space: 'source_pixels',
                normalization_version: 1,
            }),
        ).toBe(false);
        expect(
            hasFinalNormalizedPageContract({
                coordinate_space: 'final_normalized_page_1000',
                normalization_version: 2,
            }),
        ).toBe(false);
        expect(hasFinalNormalizedPageContract(null)).toBe(false);
    });
});

describe('hasRenderedPngPageContract', () => {
    it('requires rendered PNG input in addition to normalized coordinates', () => {
        expect(
            hasRenderedPngPageContract({
                coordinate_space: 'final_normalized_page_1000',
                normalization_version: 1,
                semantic_input_mode: 'rendered_png',
            }),
        ).toBe(true);
        expect(
            hasRenderedPngPageContract({
                coordinate_space: 'final_normalized_page_1000',
                normalization_version: 1,
                semantic_input_mode: 'source_pixels',
            }),
        ).toBe(false);
        expect(
            hasRenderedPngPageContract({
                coordinate_space: 'final_normalized_page_1000',
                normalization_version: 1,
            }),
        ).toBe(false);
    });
});

describe('extractionProvenancePanelState', () => {
    it('never treats extraction-linked unloaded provenance as manual', () => {
        expect(extractionProvenancePanelState(true, false, true)).toBe('loading');
        expect(extractionProvenancePanelState(true, false, false)).toBe('unavailable');
        expect(extractionProvenancePanelState(true, true, false)).toBe('present');
        expect(extractionProvenancePanelState(false, false, false)).toBe('manual');
    });
});

describe('extractionPageModelClaims', () => {
    it('labels page model claims separately with human page numbers', () => {
        expect(
            extractionPageModelClaims([
                { page_index: 0, model: 'claude-sonnet-5-5' },
                { page_index: 1, model: null },
            ]),
        ).toBe('Page 1: claude-sonnet-5-5; Page 2: unavailable');
        expect(extractionPageModelClaims([])).toBeNull();
    });
});
