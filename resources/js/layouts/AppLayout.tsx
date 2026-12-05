import { useEffect } from 'react';
import type { ReactNode } from 'react';
import { usePage } from '@inertiajs/react';
import { AppSidebar } from '@/components/AppSidebar';
import { AppErrorBoundary } from '@/components/error/AppErrorBoundary';
import { useToast } from '@/components/ui/Toast';
import type { SharedProps } from '@/types/books';

export interface AppLayoutProps {
    children: ReactNode;
    title?: string;
}

export function AppLayout({ children }: AppLayoutProps) {
    const { props } = usePage<SharedProps>();
    const { showToast } = useToast();

    useEffect(() => {
        if (props.flash?.success) {
            showToast(props.flash.success, { icon: 'success' });
        } else if (props.flash?.error) {
            showToast(props.flash.error, { icon: 'error' });
        } else if (props.flash?.status) {
            showToast(props.flash.status, { icon: 'info' });
        }
    }, [props.flash?.success, props.flash?.error, props.flash?.status, showToast]);

    return (
        <div className="app-page-bg flex min-h-screen flex-col lg:flex-row">
            <AppSidebar />
            <main className="min-w-0 flex-1">
                <AppErrorBoundary contextLabel="Workspace">{children}</AppErrorBoundary>
            </main>
        </div>
    );
}
