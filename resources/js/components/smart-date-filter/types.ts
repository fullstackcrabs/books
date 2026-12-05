export type DatePreset =
    | 'today'
    | 'yesterday'
    | 'last_7_days'
    | 'last_30_days'
    | 'this_month'
    | 'last_month'
    | 'this_quarter'
    | 'last_quarter'
    | 'this_year'
    | 'last_year'
    | 'year_to_date'
    | 'custom';

export type DateGranularity = 'day' | 'month' | 'quarter' | 'year';

export interface DateRangeValue {
    from: string;
    to: string;
    label?: string;
    preset?: DatePreset;
}

export interface PresetOption {
    value: DatePreset;
    label: string;
}
