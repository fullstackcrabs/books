import { useState } from 'react';
import type { FormEvent } from 'react';
import { Head, Link, useForm } from '@inertiajs/react';
import { BookOpen, Eye, EyeOff, Monitor, Moon, Sun } from 'lucide-react';
import { useTheme } from '@/components/ThemeContext';

export default function Register() {
    const { mode, cycle } = useTheme();
    const [showPassword, setShowPassword] = useState(false);
    const [confirmationError, setConfirmationError] = useState<string | null>(null);

    const form = useForm({
        name: '',
        email: '',
        password: '',
        password_confirmation: '',
    });

    const handleSubmit = (e: FormEvent) => {
        e.preventDefault();
        if (form.data.password !== form.data.password_confirmation) {
            setConfirmationError('Passwords do not match.');
            return;
        }
        setConfirmationError(null);
        form.post('/register', {
            onFinish: () => form.reset('password', 'password_confirmation'),
        });
    };

    const confirmationErrorMessage = confirmationError ?? form.errors.password_confirmation;

    const ThemeIcon = mode === 'dark' ? Moon : mode === 'system' ? Monitor : Sun;

    return (
        <div className="login-page relative">
            <Head title="Create account — Books" />

            <button
                type="button"
                onClick={cycle}
                aria-label="Toggle theme"
                className="fixed top-4 right-4 z-10 flex h-10 w-10 items-center justify-center rounded-xl border border-slate-200 bg-white/90 text-slate-600 shadow-xs backdrop-blur transition-colors hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900/90 dark:text-slate-300 dark:hover:bg-slate-800"
            >
                <ThemeIcon className="h-4 w-4" />
            </button>

            <div className="login-card">
                <div className="login-logo">
                    <div className="login-logo-icon">
                        <BookOpen className="h-7 w-7 text-white" />
                    </div>
                    <h1 className="login-title">Create your Books account</h1>
                    <p className="login-subtitle">One login for all your accounting workspaces</p>
                </div>

                <form onSubmit={handleSubmit} className="space-y-4">
                    <div>
                        <label
                            htmlFor="register-name"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Full name
                        </label>
                        <input
                            id="register-name"
                            type="text"
                            required
                            autoComplete="name"
                            value={form.data.name}
                            onChange={(e) => form.setData('name', e.target.value)}
                            aria-invalid={Boolean(form.errors.name)}
                            aria-describedby={form.errors.name ? 'register-name-error' : undefined}
                            placeholder="Maria Santos"
                            className="w-full rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-sm text-slate-900 transition-colors focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-100"
                        />
                        {form.errors.name && (
                            <p
                                id="register-name-error"
                                role="alert"
                                className="mt-1 text-xs text-red-600 dark:text-red-400"
                            >
                                {form.errors.name}
                            </p>
                        )}
                    </div>

                    <div>
                        <label
                            htmlFor="register-email"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Work email
                        </label>
                        <input
                            id="register-email"
                            type="email"
                            required
                            autoComplete="email"
                            value={form.data.email}
                            onChange={(e) => form.setData('email', e.target.value)}
                            aria-invalid={Boolean(form.errors.email)}
                            aria-describedby={form.errors.email ? 'register-email-error' : undefined}
                            placeholder="maria@company.com"
                            className="w-full rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-sm text-slate-900 transition-colors focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-100"
                        />
                        {form.errors.email && (
                            <p
                                id="register-email-error"
                                role="alert"
                                className="mt-1 text-xs text-red-600 dark:text-red-400"
                            >
                                {form.errors.email}
                            </p>
                        )}
                    </div>

                    <div>
                        <label
                            htmlFor="register-password"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Password
                        </label>
                        <div className="relative">
                            <input
                                id="register-password"
                                type={showPassword ? 'text' : 'password'}
                                required
                                autoComplete="new-password"
                                value={form.data.password}
                                onChange={(e) => {
                                    form.setData('password', e.target.value);
                                    setConfirmationError(null);
                                }}
                                aria-invalid={Boolean(form.errors.password)}
                                aria-describedby={form.errors.password ? 'register-password-error' : undefined}
                                placeholder="Minimum 8 characters"
                                className="w-full rounded-xl border border-slate-200 bg-white py-2.5 pr-10 pl-3.5 text-sm text-slate-900 transition-colors focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-100"
                            />
                            <button
                                type="button"
                                onClick={() => setShowPassword((prev) => !prev)}
                                aria-label={showPassword ? 'Hide password' : 'Show password'}
                                className="absolute top-1/2 right-2.5 -translate-y-1/2 rounded-lg p-1 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
                            >
                                {showPassword ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
                            </button>
                        </div>
                        {form.errors.password && (
                            <p
                                id="register-password-error"
                                role="alert"
                                className="mt-1 text-xs text-red-600 dark:text-red-400"
                            >
                                {form.errors.password}
                            </p>
                        )}
                    </div>

                    <div>
                        <label
                            htmlFor="register-password-confirm"
                            className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                        >
                            Confirm password
                        </label>
                        <input
                            id="register-password-confirm"
                            type={showPassword ? 'text' : 'password'}
                            required
                            autoComplete="new-password"
                            value={form.data.password_confirmation}
                            onChange={(e) => {
                                form.setData('password_confirmation', e.target.value);
                                setConfirmationError(null);
                            }}
                            aria-invalid={Boolean(confirmationErrorMessage)}
                            aria-describedby={confirmationErrorMessage ? 'register-password-confirm-error' : undefined}
                            placeholder="Re-enter password"
                            className="w-full rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-sm text-slate-900 transition-colors focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-100"
                        />
                        {confirmationErrorMessage && (
                            <p
                                id="register-password-confirm-error"
                                role="alert"
                                className="mt-1 text-xs text-red-600 dark:text-red-400"
                            >
                                {confirmationErrorMessage}
                            </p>
                        )}
                    </div>

                    <button
                        type="submit"
                        disabled={form.processing}
                        className="flex h-11 w-full items-center justify-center rounded-xl bg-gradient-to-r from-[var(--color-app-action-primary)] to-[var(--color-app-action-primary-end)] text-sm font-semibold text-white shadow-sm transition-all hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-60"
                    >
                        {form.processing ? 'Creating account...' : 'Create account'}
                    </button>
                </form>

                <div className="mt-6 border-t border-slate-100 pt-5 text-center text-xs text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    Already have an account?{' '}
                    <Link
                        href="/login"
                        className="font-semibold text-[var(--color-app-action-primary)] hover:underline dark:text-teal-300"
                    >
                        Sign in
                    </Link>
                </div>
            </div>
        </div>
    );
}
