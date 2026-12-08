import { useMemo } from 'react';
import { Check } from 'lucide-react';
import { ComboboxBase } from './combobox-shared';
import type { ComboboxOption } from './combobox-shared';

export interface MultiCheckboxComboboxProps {
    options: ComboboxOption[];
    values: string[];
    onChange: (values: string[]) => void;
    placeholder?: string;
    searchPlaceholder?: string;
    emptyText?: string;
    disabled?: boolean;
    className?: string;
    triggerClassName?: string;
    maxDropdownHeight?: number;
    id?: string;
    ariaLabel?: string;
    ariaLabelledBy?: string;
}

export function MultiCheckboxCombobox({
    options,
    values,
    onChange,
    placeholder = 'Select options...',
    searchPlaceholder = 'Search...',
    emptyText = 'No options found',
    disabled = false,
    className = '',
    triggerClassName = '',
    maxDropdownHeight = 256,
    id,
    ariaLabel,
    ariaLabelledBy,
}: MultiCheckboxComboboxProps) {
    const selectedSet = useMemo(() => new Set(values), [values]);

    const toggleValue = (value: string) => {
        if (selectedSet.has(value)) {
            onChange(values.filter((item) => item !== value));
        } else {
            onChange([...values, value]);
        }
    };

    const summaryLabel = useMemo(() => {
        if (values.length === 0) return null;
        if (values.length === 1) {
            return options.find((option) => option.value === values[0])?.label ?? values[0];
        }
        return `${values.length} selected`;
    }, [options, values]);

    return (
        <ComboboxBase
            options={options}
            multiple
            selectedValues={values}
            onActivateOption={(option) => toggleValue(option.value)}
            summary={<span className="truncate font-medium">{summaryLabel}</span>}
            placeholder={<span className="text-slate-400 dark:text-slate-500">{placeholder}</span>}
            triggerTitle={summaryLabel ?? undefined}
            searchPlaceholder={searchPlaceholder}
            emptyText={emptyText}
            disabled={disabled}
            className={className}
            triggerClassName={triggerClassName}
            maxDropdownHeight={maxDropdownHeight}
            id={id}
            ariaLabel={ariaLabel}
            ariaLabelledBy={ariaLabelledBy}
            showClear
            clearLabel="Clear selected items"
            onClear={() => onChange([])}
            renderOption={(option, checked) => (
                <div className="flex min-w-0 flex-1 items-center gap-2.5">
                    <span
                        aria-hidden="true"
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition-colors ${
                            checked
                                ? 'border-[#2a9d8f] bg-[#2a9d8f] text-white'
                                : 'border-slate-300 bg-white dark:border-slate-600 dark:bg-slate-900'
                        }`}
                    >
                        {checked && <Check className="h-3 w-3" />}
                    </span>
                    <span className="min-w-0 flex-1">
                        <span className="block truncate font-medium">{option.label}</span>
                        {option.sublabel && (
                            <span className="block truncate text-xs text-slate-400">{option.sublabel}</span>
                        )}
                    </span>
                </div>
            )}
        />
    );
}
