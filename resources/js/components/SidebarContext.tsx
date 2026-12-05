import { createContext, useCallback, useContext, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { useMinWidth } from '@/hooks/useBreakpoint';

interface SidebarContextValue {
    collapsed: boolean;
    toggle: () => void;
}

const SidebarContext = createContext<SidebarContextValue>({
    collapsed: false,
    toggle: () => {},
});

export function SidebarProvider({ children }: { children: ReactNode }) {
    const isWide = useMinWidth('xl');
    const [collapsed, setCollapsed] = useState(false);

    const lastAutoRef = useRef<boolean | null>(null);
    useEffect(() => {
        const auto = !isWide;
        if (lastAutoRef.current === auto) return;
        lastAutoRef.current = auto;
        setCollapsed(auto);
    }, [isWide]);

    const toggle = useCallback(() => setCollapsed((c) => !c), []);

    return <SidebarContext.Provider value={{ collapsed, toggle }}>{children}</SidebarContext.Provider>;
}

export function useSidebar(): SidebarContextValue {
    return useContext(SidebarContext);
}
