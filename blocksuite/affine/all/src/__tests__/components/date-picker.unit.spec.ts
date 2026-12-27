import { DatePicker, effects } from "@blocksuite/affine-components/date-picker";
import { afterEach, beforeAll, describe, expect, test } from "vitest";

describe("date picker", () => {
  beforeAll(() => {
    effects();
    // The picker computes its matrix in `updated`, and Lit warns about it in
    // development. The Vitest config of this package throws on any log.
    DatePicker.disableWarning?.("change-in-update");
  });

  afterEach(() => {
    document.body.replaceChildren();
  });

  async function createDatePicker(date: Date) {
    const picker = new DatePicker();
    picker.value = date.getTime();
    document.body.append(picker);
    await picker.updateComplete;

    const click = async (selector: string) => {
      picker.shadowRoot?.querySelector<HTMLElement>(selector)?.click();
      await picker.updateComplete;
    };
    const shown = () =>
      `${picker.monthLabel} ${picker.date}, ${picker.yearLabel}`;

    return { picker, click, shown };
  }

  test("next month does not skip a shorter month", async () => {
    const { click, shown } = await createDatePicker(new Date(2027, 0, 31));

    await click('[aria-label="next month"]');
    expect(shown()).toBe("Feb 28, 2027");
    await click('[aria-label="next month"]');
    expect(shown()).toBe("Mar 28, 2027");
  });

  test("previous month moves to a shorter month", async () => {
    const { click, shown } = await createDatePicker(new Date(2026, 11, 31));

    await click('[aria-label="previous month"]');
    expect(shown()).toBe("Nov 30, 2026");
  });

  test("next month moves across the year", async () => {
    const { click, shown } = await createDatePicker(new Date(2026, 11, 31));

    await click('[aria-label="next month"]');
    expect(shown()).toBe("Jan 31, 2027");
  });

  test("selects a shorter month in the month selector", async () => {
    const { picker, click, shown } = await createDatePicker(
      new Date(2026, 11, 31),
    );

    picker.toggleMonthSelector();
    await picker.updateComplete;
    await click('.month-cell[aria-label="Feb"]');
    expect(shown()).toBe("Feb 28, 2026");
  });

  test("keeps February when selecting a non-leap year", async () => {
    const { picker, click, shown } = await createDatePicker(
      new Date(2028, 1, 29),
    );

    picker.toggleYearSelector();
    await picker.updateComplete;
    await click('.year-cell[aria-label="2027"]');
    expect(shown()).toBe("Feb 28, 2027");
  });
});
