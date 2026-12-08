import { useMemo } from 'react';
import type { ReactNode } from 'react';
import { ComboboxBase, type ComboboxOption } from './combobox-shared';

export type { ComboboxOption } from './combobox-shared';

export interface ComboboxProps {
    options: ComboboxOption[];
    value: string;
    onChange: (value: string) => void;
    placeholder?: string;
    searchPlaceholder?: string;
    emptyText?: string;
    allowClear?: boolean;
    disabled?: boolean;
    className?: string;
    triggerClassName?: string;
    maxDropdownHeight?: number;
    onCreateNew?: (searchTerm: string) => void;
    createNewLabel?: string | ((searchTerm: string) => string);
    renderOption?: (option: ComboboxOption, isSelected: boolean) => ReactNode;
    renderValue?: (option: ComboboxOption | undefined) => ReactNode;
    id?: string;
    ariaLabel?: string;
    ariaLabelledBy?: string;
}

export function Combobox({
    options,
    value,
    onChange,
    placeholder = 'Select...',
    searchPlaceholder = 'Search...',
    emptyText = 'No matches found',
    allowClear = false,
    disabled = false,
    className = '',
    triggerClassName = '',
    maxDropdownHeight = 280,
    onCreateNew,
    createNewLabel,
    renderOption,
    renderValue,
    id,
    ariaLabel,
    ariaLabelledBy,
}: ComboboxProps) {
    const selectedOption = useMemo(() => options.find((opt) => opt.value === value), [options, value]);

    return (
        <ComboboxBase
            options={options}
            selectedValues={value ? [value] : []}
            showSummaryWhenEmpty={Boolean(renderValue)}
            onActivateOption={(option) => onChange(option.value)}
            summary={
                renderValue ? (
                    renderValue(selectedOption)
                ) : (
                    <span className="truncate font-medium">{selectedOption?.label}</span>
                )
            }
            placeholder={<span className="text-slate-400 dark:text-slate-500">{placeholder}</span>}
            triggerTitle={selectedOption?.label}
            searchPlaceholder={searchPlaceholder}
            emptyText={emptyText}
            disabled={disabled}
            className={className}
            triggerClassName={triggerClassName}
            maxDropdownHeight={maxDropdownHeight}
            onCreateNew={onCreateNew}
            createNewLabel={createNewLabel}
            renderOption={renderOption}
            id={id}
            ariaLabel={ariaLabel}
            ariaLabelledBy={ariaLabelledBy}
            showClear={allowClear}
            clearLabel="Clear selection"
            onClear={() => onChange('')}
        />
    );
}
