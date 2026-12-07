import { useEffect, useRef, useState } from 'react';
import type { ClipboardEvent, FormEvent, KeyboardEvent } from 'react';
import { Head, Link, useForm } from '@inertiajs/react';
import { ArrowLeft, BookOpen, Eye, EyeOff, KeyRound, Mail, Monitor, Moon, Sun } from 'lucide-react';
import { useTheme } from '@/components/ThemeContext';

const AUTH_TABS = [
    { key: 'password', label: 'Email & Password', icon: KeyRound },
    { key: 'otp', label: 'Email OTP', icon: Mail },
] as const;

type AuthTab = (typeof AUTH_TABS)[number]['key'];

export interface LoginPageProps {
    status?: string | null;
    otpSent?: boolean;
    otpEmail?: string;
    initialTab?: 'password' | 'otp';
}

export default function Login({ status, otpSent = false, otpEmail = '', initialTab = 'password' }: LoginPageProps) {
    const { mode, cycle } = useTheme();
    const [tab, setTab] = useState<AuthTab>(otpSent ? 'otp' : initialTab);
    const [showPassword, setShowPassword] = useState(false);
    const [otpStep, setOtpStep] = useState<'email' | 'code'>(otpSent ? 'code' : 'email');
    const [otpDigits, setOtpDigits] = useState<string[]>(['', '', '', '', '', '']);
    const [resendCooldown, setResendCooldown] = useState(otpSent ? 60 : 0);
    const otpRefs = useRef<Array<HTMLInputElement | null>>([]);

    const passwordForm = useForm({
        email: '',
        password: '',
        remember: true,
    });

    const otpRequestForm = useForm({
        email: otpEmail,
    });

    const otpVerifyForm = useForm({
        email: otpEmail,
        code: '',
    });

    useEffect(() => {
        if (resendCooldown <= 0) return;
        const timer = window.setTimeout(() => setResendCooldown((c) => Math.max(0, c - 1)), 1000);
        return () => window.clearTimeout(timer);
    }, [resendCooldown]);

    const handlePasswordSubmit = (e: FormEvent) => {
        e.preventDefault();
        passwordForm.post('/login', {
            onFinish: () => passwordForm.reset('password'),
        });
    };

    const handleRequestOtp = (e: FormEvent) => {
        e.preventDefault();
        otpRequestForm.post('/login/otp', {
            preserveScroll: true,
            onSuccess: () => {
                otpVerifyForm.setData('email', otpRequestForm.data.email);
                setOtpStep('code');
                setOtpDigits(['', '', '', '', '', '']);
                setResendCooldown(60);
                requestAnimationFrame(() => otpRefs.current[0]?.focus());
            },
        });
    };

    const handleVerifyOtp = (e?: FormEvent, explicitCode?: string) => {
        if (e) e.preventDefault();
        const code = explicitCode ?? otpDigits.join('');
        if (code.length !== 6) return;
        otpVerifyForm.transform((data) => ({ ...data, code }));
        otpVerifyForm.post('/login/otp/verify', {
            preserveScroll: true,
        });
    };

    const handleDigitChange = (index: number, raw: string) => {
        const digit = raw.replace(/\D/g, '').slice(-1);
        const next = [...otpDigits];
        next[index] = digit;
        setOtpDigits(next);

        if (digit && index < 5) {
            otpRefs.current[index + 1]?.focus();
        }
        const joined = next.join('');
        if (joined.length === 6) {
            handleVerifyOtp(undefined, joined);
        }
    };

    const handleDigitKeyDown = (index: number, e: KeyboardEvent<HTMLInputElement>) => {
        if (e.key === 'Backspace' && !otpDigits[index] && index > 0) {
            otpRefs.current[index - 1]?.focus();
        }
    };

    const handleDigitPaste = (e: ClipboardEvent<HTMLInputElement>) => {
        e.preventDefault();
        const pasted = e.clipboardData.getData('text').replace(/\D/g, '').slice(0, 6);
        if (!pasted) return;
        const next = ['', '', '', '', '', ''];
        for (let i = 0; i < pasted.length; i += 1) next[i] = pasted[i];
        setOtpDigits(next);
        if (pasted.length === 6) {
            handleVerifyOtp(undefined, pasted);
        } else {
            otpRefs.current[Math.min(pasted.length, 5)]?.focus();
        }
    };

    const focusAuthTab = (nextTab: AuthTab) => {
        setTab(nextTab);
        requestAnimationFrame(() => document.getElementById(`login-tab-${nextTab}`)?.focus());
    };

    const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
        const currentIndex = AUTH_TABS.findIndex((item) => item.key === tab);
        let nextIndex: number | null = null;
        if (event.key === 'ArrowRight') nextIndex = (currentIndex + 1) % AUTH_TABS.length;
        if (event.key === 'ArrowLeft') nextIndex = (currentIndex - 1 + AUTH_TABS.length) % AUTH_TABS.length;
        if (event.key === 'Home') nextIndex = 0;
        if (event.key === 'End') nextIndex = AUTH_TABS.length - 1;
        if (nextIndex === null) return;
        event.preventDefault();
        focusAuthTab(AUTH_TABS[nextIndex].key);
    };

    const ThemeIcon = mode === 'dark' ? Moon : mode === 'system' ? Monitor : Sun;

    return (
        <div className="login-page relative">
            <Head title="Sign in — Books" />

            <button
                type="button"
                onClick={cycle}
                aria-label={`Theme is ${mode}; switch theme`}
                className="fixed top-4 right-4 z-10 flex h-10 w-10 items-center justify-center rounded-xl border border-slate-200 bg-white/90 text-slate-600 shadow-xs backdrop-blur transition-colors hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900/90 dark:text-slate-300 dark:hover:bg-slate-800"
            >
                <ThemeIcon className="h-4 w-4" />
            </button>

            <div className="login-card">
                <div className="login-logo">
                    <div className="login-logo-icon">
                        <BookOpen className="h-7 w-7 text-white" />
                    </div>
                    <h1 className="login-title">Sign in to Books</h1>
                    <p className="login-subtitle">Double-entry accounting for your workspaces</p>
                </div>

                {status && (
                    <div
                        role="status"
                        className="mb-4 rounded-xl border border-emerald-200 bg-emerald-50 px-3.5 py-2.5 text-xs font-medium text-emerald-800 dark:border-emerald-900/60 dark:bg-emerald-950/40 dark:text-emerald-200"
                    >
                        {status}
                    </div>
                )}

                <div
                    role="tablist"
                    aria-label="Authentication method"
                    className="mb-5 grid grid-cols-2 rounded-xl bg-slate-100 p-1 dark:bg-slate-800/80"
                >
                    {AUTH_TABS.map((item) => {
                        const Icon = item.icon;
                        const selected = tab === item.key;
                        return (
                            <button
                                key={item.key}
                                id={`login-tab-${item.key}`}
                                type="button"
                                role="tab"
                                aria-selected={selected}
                                aria-controls="login-panel-active"
                                tabIndex={selected ? 0 : -1}
                                onClick={() => setTab(item.key)}
                                onKeyDown={handleTabKeyDown}
                                className={`flex items-center justify-center gap-1.5 rounded-lg py-2 text-xs font-semibold transition-all ${
                                    selected
                                        ? 'bg-white text-slate-900 shadow-xs dark:bg-slate-900 dark:text-white'
                                        : 'text-slate-500 hover:text-slate-700 dark:text-slate-400 dark:hover:text-slate-200'
                                }`}
                            >
                                <Icon className="h-3.5 w-3.5" />
                                {item.label}
                            </button>
                        );
                    })}
                </div>

                <div role="tabpanel" id="login-panel-active" aria-labelledby={`login-tab-${tab}`}>
                    {tab === 'password' ? (
                        <form onSubmit={handlePasswordSubmit} className="space-y-4">
                            <div>
                                <label
                                    htmlFor="login-email"
                                    className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                                >
                                    Email address
                                </label>
                                <input
                                    id="login-email"
                                    type="email"
                                    required
                                    autoComplete="email"
                                    value={passwordForm.data.email}
                                    onChange={(e) => passwordForm.setData('email', e.target.value)}
                                    aria-invalid={Boolean(passwordForm.errors.email)}
                                    aria-describedby={passwordForm.errors.email ? 'login-email-error' : undefined}
                                    placeholder="you@company.com"
                                    className="w-full rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-sm text-slate-900 transition-colors focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-100"
                                />
                                {passwordForm.errors.email && (
                                    <p
                                        id="login-email-error"
                                        role="alert"
                                        className="mt-1 text-xs text-red-600 dark:text-red-400"
                                    >
                                        {passwordForm.errors.email}
                                    </p>
                                )}
                            </div>

                            <div>
                                <label
                                    htmlFor="login-password"
                                    className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                                >
                                    Password
                                </label>
                                <div className="relative">
                                    <input
                                        id="login-password"
                                        type={showPassword ? 'text' : 'password'}
                                        required
                                        autoComplete="current-password"
                                        value={passwordForm.data.password}
                                        onChange={(e) => passwordForm.setData('password', e.target.value)}
                                        aria-invalid={Boolean(passwordForm.errors.password)}
                                        aria-describedby={
                                            passwordForm.errors.password ? 'login-password-error' : undefined
                                        }
                                        placeholder="Enter your password"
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
                                {passwordForm.errors.password && (
                                    <p
                                        id="login-password-error"
                                        role="alert"
                                        className="mt-1 text-xs text-red-600 dark:text-red-400"
                                    >
                                        {passwordForm.errors.password}
                                    </p>
                                )}
                            </div>

                            <label className="flex cursor-pointer items-center gap-2 text-xs text-slate-600 dark:text-slate-400">
                                <input
                                    type="checkbox"
                                    checked={passwordForm.data.remember}
                                    onChange={(e) => passwordForm.setData('remember', e.target.checked)}
                                    className="h-4 w-4 rounded border-slate-300 text-[#2a9d8f] focus:ring-[#2a9d8f]"
                                />
                                Keep me signed in on this device
                            </label>

                            <button
                                type="submit"
                                disabled={passwordForm.processing}
                                className="flex h-11 w-full items-center justify-center rounded-xl bg-gradient-to-r from-[var(--color-app-action-primary)] to-[var(--color-app-action-primary-end)] text-sm font-semibold text-white shadow-sm transition-all hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-60"
                            >
                                {passwordForm.processing ? 'Signing in...' : 'Sign in'}
                            </button>
                        </form>
                    ) : otpStep === 'email' ? (
                        <form onSubmit={handleRequestOtp} className="space-y-4">
                            <div>
                                <label
                                    htmlFor="otp-email"
                                    className="mb-1.5 block text-xs font-semibold text-slate-700 dark:text-slate-300"
                                >
                                    Email address
                                </label>
                                <input
                                    id="otp-email"
                                    type="email"
                                    required
                                    autoComplete="email"
                                    value={otpRequestForm.data.email}
                                    onChange={(e) => otpRequestForm.setData('email', e.target.value)}
                                    aria-invalid={Boolean(otpRequestForm.errors.email)}
                                    aria-describedby={otpRequestForm.errors.email ? 'otp-email-error' : undefined}
                                    placeholder="you@company.com"
                                    className="w-full rounded-xl border border-slate-200 bg-white px-3.5 py-2.5 text-sm text-slate-900 transition-colors focus:border-[#2a9d8f] focus:ring-2 focus:ring-[#2a9d8f]/15 focus:outline-none dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-100"
                                />
                                {otpRequestForm.errors.email && (
                                    <p
                                        id="otp-email-error"
                                        role="alert"
                                        className="mt-1 text-xs text-red-600 dark:text-red-400"
                                    >
                                        {otpRequestForm.errors.email}
                                    </p>
                                )}
                            </div>
                            <p className="text-xs text-slate-500 dark:text-slate-400">
                                We&apos;ll email you a 6-digit one-time verification code valid for 10 minutes.
                            </p>
                            <button
                                type="submit"
                                disabled={otpRequestForm.processing}
                                className="flex h-11 w-full items-center justify-center rounded-xl bg-gradient-to-r from-[var(--color-app-action-primary)] to-[var(--color-app-action-primary-end)] text-sm font-semibold text-white shadow-sm transition-all hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-60"
                            >
                                {otpRequestForm.processing ? 'Sending code...' : 'Send 6-digit code'}
                            </button>
                        </form>
                    ) : (
                        <form onSubmit={handleVerifyOtp} className="space-y-4">
                            <div className="flex items-center justify-between">
                                <button
                                    type="button"
                                    onClick={() => setOtpStep('email')}
                                    className="inline-flex items-center gap-1 text-xs font-medium text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
                                >
                                    <ArrowLeft className="h-3.5 w-3.5" />
                                    Change email
                                </button>
                                <span className="truncate text-xs font-medium text-slate-700 dark:text-slate-300">
                                    {otpVerifyForm.data.email || otpRequestForm.data.email}
                                </span>
                            </div>

                            <div
                                className="login-otp-row"
                                role="group"
                                aria-label="6-digit verification code"
                                aria-describedby={otpVerifyForm.errors.code ? 'otp-code-error' : undefined}
                                onPaste={handleDigitPaste}
                            >
                                {otpDigits.map((digit, index) => (
                                    <input
                                        key={index}
                                        ref={(el) => {
                                            otpRefs.current[index] = el;
                                        }}
                                        type="text"
                                        inputMode="numeric"
                                        maxLength={1}
                                        aria-label={`Verification code digit ${index + 1}`}
                                        aria-invalid={Boolean(otpVerifyForm.errors.code)}
                                        autoComplete={index === 0 ? 'one-time-code' : 'off'}
                                        value={digit}
                                        onChange={(e) => handleDigitChange(index, e.target.value)}
                                        onKeyDown={(e) => handleDigitKeyDown(index, e)}
                                        className="login-otp-input"
                                    />
                                ))}
                            </div>

                            {otpVerifyForm.errors.code && (
                                <p
                                    id="otp-code-error"
                                    role="alert"
                                    className="text-center text-xs text-red-600 dark:text-red-400"
                                >
                                    {otpVerifyForm.errors.code}
                                </p>
                            )}

                            <button
                                type="submit"
                                disabled={otpVerifyForm.processing || otpDigits.join('').length !== 6}
                                className="flex h-11 w-full items-center justify-center rounded-xl bg-gradient-to-r from-[var(--color-app-action-primary)] to-[var(--color-app-action-primary-end)] text-sm font-semibold text-white shadow-sm transition-all hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-60"
                            >
                                {otpVerifyForm.processing ? 'Verifying...' : 'Verify & sign in'}
                            </button>

                            <div className="text-center text-xs text-slate-500 dark:text-slate-400">
                                {resendCooldown > 0 ? (
                                    <span>Resend code in {resendCooldown}s</span>
                                ) : (
                                    <button
                                        type="button"
                                        onClick={handleRequestOtp}
                                        className="font-semibold text-[var(--color-app-action-primary)] hover:underline dark:text-teal-300"
                                    >
                                        Resend verification code
                                    </button>
                                )}
                            </div>
                        </form>
                    )}
                </div>

                <div className="mt-6 border-t border-slate-100 pt-5 text-center text-xs text-slate-500 dark:border-slate-800 dark:text-slate-400">
                    New to Books?{' '}
                    <Link
                        href="/register"
                        className="font-semibold text-[var(--color-app-action-primary)] hover:underline dark:text-teal-300"
                    >
                        Create an account
                    </Link>
                </div>
            </div>
        </div>
    );
}
