import { useEffect, useRef } from 'react';
import type { RefObject } from 'react';

let lockCount = 0;
let savedScrollY = 0;

export function useScrollLock(active: boolean): void {
    useEffect(() => {
        if (!active || typeof document === 'undefined') return;

        if (lockCount === 0) {
            savedScrollY = window.scrollY;
            const { body } = document;
            const scrollbar = window.innerWidth - document.documentElement.clientWidth;
            body.style.position = 'fixed';
            body.style.top = `-${savedScrollY}px`;
            body.style.left = '0';
            body.style.right = '0';
            body.style.width = '100%';
            if (scrollbar > 0) body.style.paddingRight = `${scrollbar}px`;
        }
        lockCount += 1;

        return () => {
            lockCount -= 1;
            if (lockCount > 0) return;
            const { body } = document;
            body.style.position = '';
            body.style.top = '';
            body.style.left = '';
            body.style.right = '';
            body.style.width = '';
            body.style.paddingRight = '';
            window.scrollTo(0, savedScrollY);
        };
    }, [active]);
}

const FOCUSABLE = [
    'a[href]',
    'button:not([disabled])',
    "input:not([disabled]):not([type='hidden'])",
    'select:not([disabled])',
    'textarea:not([disabled])',
    "[tabindex]:not([tabindex='-1'])",
].join(',');

export function useFocusTrap(active: boolean, containerRef: RefObject<HTMLElement | null>): void {
    const restoreRef = useRef<HTMLElement | null>(null);

    useEffect(() => {
        if (!active) return;
        restoreRef.current = document.activeElement as HTMLElement | null;

        const container = containerRef.current;
        if (!container) return;

        const initial =
            container.querySelector<HTMLElement>('[data-autofocus]') ??
            container.querySelector<HTMLElement>(FOCUSABLE) ??
            container;
        const raf = requestAnimationFrame(() => initial.focus({ preventScroll: true }));

        const onKeyDown = (e: KeyboardEvent) => {
            if (e.key !== 'Tab') return;
            const items = Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
                (el) => el.offsetParent !== null || el === document.activeElement,
            );
            if (items.length === 0) {
                e.preventDefault();
                return;
            }
            const first = items[0];
            const last = items[items.length - 1];
            if (e.shiftKey && document.activeElement === first) {
                e.preventDefault();
                last.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
                e.preventDefault();
                first.focus();
            }
        };

        container.addEventListener('keydown', onKeyDown);
        return () => {
            cancelAnimationFrame(raf);
            container.removeEventListener('keydown', onKeyDown);
            restoreRef.current?.focus({ preventScroll: true });
        };
    }, [active, containerRef]);
}

const escapeStack: Array<() => void> = [];

export function useEscapeKey(active: boolean, onEscape: () => void): void {
    const handlerRef = useRef(onEscape);
    handlerRef.current = onEscape;

    useEffect(() => {
        if (!active) return;
        const entry = () => handlerRef.current();
        escapeStack.push(entry);

        const onKeyDown = (e: KeyboardEvent) => {
            if (e.key !== 'Escape') return;
            if (e.target instanceof HTMLElement && e.target.closest('[data-combobox-popup]')) return;
            if (escapeStack[escapeStack.length - 1] !== entry) return;
            e.stopPropagation();
            entry();
        };

        document.addEventListener('keydown', onKeyDown, true);
        return () => {
            document.removeEventListener('keydown', onKeyDown, true);
            const i = escapeStack.indexOf(entry);
            if (i !== -1) escapeStack.splice(i, 1);
        };
    }, [active]);
}
