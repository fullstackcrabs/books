import '../css/app.css';
import '../css/auth.css';
import { createInertiaApp, router } from '@inertiajs/react';
import { AppErrorBoundary } from '@/components/error/AppErrorBoundary';
import { SidebarProvider } from '@/components/SidebarContext';
import { ThemeProvider } from '@/components/ThemeContext';
import { ToastProvider } from '@/components/ui/Toast';
import { initWorkspaceEcho } from '@/lib/realtime';

initWorkspaceEcho();

void createInertiaApp({
    serverHead: true,
    progress: {
        color: '#2a9d8f',
    },
    withApp: (app) => (
        <AppErrorBoundary contextLabel="Books">
            <ThemeProvider>
                <SidebarProvider>
                    <ToastProvider>{app}</ToastProvider>
                </SidebarProvider>
            </ThemeProvider>
        </AppErrorBoundary>
    ),
});

if (import.meta.env.DEV && typeof document !== 'undefined') {
    document.addEventListener('laravel:restarted', (event) => {
        event.preventDefault();
        router.reload();
    });
}
