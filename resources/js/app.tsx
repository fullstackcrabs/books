import '../css/app.css';
import '../css/auth.css';
import { createInertiaApp, router } from '@inertiajs/react';
import { createRoot } from 'react-dom/client';
import { AppErrorBoundary } from '@/components/error/AppErrorBoundary';
import { SidebarProvider } from '@/components/SidebarContext';
import { ThemeProvider } from '@/components/ThemeContext';
import { ToastProvider } from '@/components/ui/Toast';

void createInertiaApp({
    serverHead: true,
    progress: {
        color: '#2a9d8f',
    },
    setup({ el, App, props }) {
        if (!el) return;
        createRoot(el).render(
            <AppErrorBoundary contextLabel="Books">
                <ThemeProvider>
                    <SidebarProvider>
                        <ToastProvider>
                            <App {...props} />
                        </ToastProvider>
                    </SidebarProvider>
                </ThemeProvider>
            </AppErrorBoundary>,
        );
    },
});

if (import.meta.env.DEV && typeof document !== 'undefined') {
    document.addEventListener('laravel:restarted', (event) => {
        event.preventDefault();
        router.reload();
    });
}
