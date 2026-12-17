/**
 * Sunday-first week day labels.
 * `short` comes from the translated `com.affine.calendar-date-picker.week-days` string;
 * `narrow` is the locale's narrow weekday name, used when there is no room for `short`
 * (taking the first character of `short` collapses e.g. `周日,周一` to `周`).
 */
export function getWeekDayLabels(weekDays: string, language?: string) {
  const short = weekDays.split(/[,،]/).map(day => day.trim());
  const format = new Intl.DateTimeFormat(language, {
    weekday: 'narrow',
    timeZone: 'UTC',
  });
  // 2023-01-01 is a Sunday
  const narrow = short.map((_, day) =>
    format.format(new Date(Date.UTC(2023, 0, 1 + day)))
  );
  return { short, narrow };
}
