import { Injectable } from '@nestjs/common';
import { Prisma } from '@prisma/client';

import { BaseModel } from './base';

export interface UpsertCalendarEventInput {
  subscriptionId: string;
  externalEventId: string;
  recurrenceId?: string | null;
  etag?: string | null;
  status?: string | null;
  title?: string | null;
  description?: string | null;
  location?: string | null;
  startAtUtc: Date;
  endAtUtc: Date;
  originalTimezone?: string | null;
  allDay: boolean;
  providerUpdatedAt?: Date | null;
  raw: Prisma.InputJsonValue;
}

@Injectable()
export class CalendarEventModel extends BaseModel {
  async upsertMany(events: UpsertCalendarEventInput[]) {
    const unique = new Map<string, UpsertCalendarEventInput>();
    for (const event of events) {
      const recurrenceId = event.recurrenceId ?? event.externalEventId;
      unique.set(
        JSON.stringify([
          event.subscriptionId,
          event.externalEventId,
          recurrenceId,
        ]),
        {
          ...event,
          recurrenceId,
        }
      );
    }

    const rows = [...unique.values()];
    for (let i = 0; i < rows.length; i += 500) {
      const values = rows.slice(i, i + 500).map(
        event => Prisma.sql`(
        gen_random_uuid()::text, ${event.subscriptionId}, ${event.externalEventId},
        ${event.recurrenceId}, ${event.etag ?? null}, ${event.status ?? null},
        ${event.title ?? null}, ${event.description ?? null}, ${event.location ?? null},
        ${event.startAtUtc}, ${event.endAtUtc}, ${event.originalTimezone ?? null},
        ${event.allDay}, ${event.providerUpdatedAt ?? null}, ${JSON.stringify(event.raw)}::jsonb, NOW()
      )`
      );
      await this.db.$executeRaw`
        INSERT INTO calendar_events (
          id, subscription_id, external_event_id, recurrence_id, etag, status, title,
          description, location, start_at_utc, end_at_utc, original_timezone,
          all_day, provider_updated_at, raw, updated_at
        ) VALUES ${Prisma.join(values)}
        ON CONFLICT (subscription_id, external_event_id, recurrence_id) DO UPDATE SET
          etag = EXCLUDED.etag, status = EXCLUDED.status, title = EXCLUDED.title,
          description = EXCLUDED.description, location = EXCLUDED.location,
          start_at_utc = EXCLUDED.start_at_utc, end_at_utc = EXCLUDED.end_at_utc,
          original_timezone = EXCLUDED.original_timezone, all_day = EXCLUDED.all_day,
          provider_updated_at = EXCLUDED.provider_updated_at, raw = EXCLUDED.raw,
          updated_at = EXCLUDED.updated_at
      `;
    }
  }

  async deleteBySubscription(subscriptionId: string) {
    return await this.db.calendarEvent.deleteMany({
      where: { subscriptionId },
    });
  }

  async deleteBySubscriptionIds(subscriptionIds: string[]) {
    return await this.db.calendarEvent.deleteMany({
      where: { subscriptionId: { in: subscriptionIds } },
    });
  }

  async deleteByIds(ids: string[]) {
    return await this.db.calendarEvent.deleteMany({
      where: { id: { in: ids } },
    });
  }

  async deleteByExternalIds(
    subscriptionId: string,
    externalEventIds: string[]
  ) {
    if (externalEventIds.length === 0) {
      return;
    }

    await this.db.calendarEvent.deleteMany({
      where: {
        subscriptionId,
        externalEventId: { in: externalEventIds },
      },
    });
  }

  async deleteMissingInRange(
    subscriptionId: string,
    from: Date,
    to: Date,
    events: UpsertCalendarEventInput[],
    failedEventIds: string[]
  ) {
    const toKey = (event: {
      externalEventId: string;
      recurrenceId?: string | null;
    }) =>
      JSON.stringify([
        event.externalEventId,
        event.recurrenceId ?? event.externalEventId,
      ]);
    const returned = new Set(events.map(toKey));
    const stored = await this.db.calendarEvent.findMany({
      where: {
        subscriptionId,
        externalEventId: { notIn: failedEventIds },
        startAtUtc: { gte: from },
        endAtUtc: { lte: to },
      },
      select: { id: true, externalEventId: true, recurrenceId: true },
    });

    return await this.deleteByIds(
      stored.filter(event => !returned.has(toKey(event))).map(({ id }) => id)
    );
  }

  async listBySubscriptionsInRange(
    subscriptionIds: string[],
    from: Date,
    to: Date
  ) {
    if (subscriptionIds.length === 0) {
      return [];
    }

    return await this.db.calendarEvent.findMany({
      where: {
        subscriptionId: { in: subscriptionIds },
        startAtUtc: { lt: to },
        endAtUtc: { gt: from },
      },
      orderBy: [{ startAtUtc: 'asc' }, { endAtUtc: 'asc' }],
    });
  }
}
