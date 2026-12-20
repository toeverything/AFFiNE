import { satisfies, valid, validRange } from 'semver';
import { z } from 'zod';

import { resolveAPI } from './api-version';

export const identifier = z
  .string()
  .max(160)
  .regex(/^[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)+$/);
const name = z.string().min(1).max(200);
const token = z.string().regex(/^[\w.-]+$/);
const icon = z
  .string()
  .min(1)
  .max(2048)
  .regex(/^[Mm][MmLlHhVvCcSsQqTtAaZz\d.,\s+-]*$/);
const range = z
  .string()
  .min(1)
  .refine(value => !!validRange(value));
export const path = z
  .string()
  .regex(/^(?:[a-zA-Z0-9_-][\w.-]*\/)*[a-zA-Z0-9_-][\w.-]*$/);
const command = z.object({
  id: token,
  title: name,
  keybinding: name.optional(),
  icon: icon.optional(),
  editor: z
    .object({
      surfaces: z
        .array(z.enum(['slash', 'toolbar', 'more', 'mobile']))
        .nonempty(),
      title: name.optional(),
      aliases: z.array(name).optional(),
      flavours: z.array(name).nonempty().optional(),
      selection: z.enum(['text', 'caret', 'block']).optional(),
      write: z.boolean().optional(),
    })
    .optional(),
});
const slot = z.object({ id: token, title: name, slot: token });
export const manifest = z
  .object({
    id: identifier,
    name,
    description: z.string().max(400).optional(),
    icon: icon.optional(),
    version: z.string().refine(value => !!valid(value)),
    apiVersion: range,
    engines: z.object({ affine: range }).optional(),
    tier: z.enum(['stable', 'internals']),
    main: z.literal('dist/renderer.js'),
    node: z.literal('dist/node.js').optional(),
    activation: z
      .array(
        z
          .string()
          .regex(/^on(Startup|Workspace|Doc|(?:Command|Block|Slot):[\w.:-]+)$/)
      )
      .default([]),
    dependencies: z.record(identifier, range).default({}),
    capabilities: z
      .array(z.enum(['storage', 'node', 'workspace.write', 'net']))
      .default([]),
    platforms: z
      .array(z.enum(['desktop', 'web', 'mobile', 'ios', 'android']))
      .min(1),
    contributes: z
      .object({
        commands: z.array(command).default([]),
        slots: z.array(slot).default([]),
        settings: z
          .object({
            $ref: z
              .string()
              .transform(s => s.replace(/^\.\//, ''))
              .pipe(path),
          })
          .optional(),
        blockFlavours: z
          .array(z.string().regex(/^[\w.-]+:[\w-]+$/))
          .default([]),
      })
      .default({}),
  })
  .superRefine((definition, ctx) => {
    const reject = (message: string) =>
      ctx.addIssue({ code: 'custom', message });
    if (definition.tier === 'internals' && !definition.engines) {
      reject('Internals require engines.affine');
    }
    if (definition.node && !definition.capabilities.includes('node')) {
      reject('Node entry requires node capability');
    }
    for (const command of definition.contributes.commands) {
      if (
        command.editor?.write &&
        !definition.capabilities.includes('workspace.write')
      ) {
        reject(`Editor command ${command.id} requires workspace.write`);
      }
      const surfaces: string[] = command.editor?.surfaces ?? [];
      if (
        new Set(surfaces).size !== surfaces.length ||
        (surfaces.includes('more') && surfaces.includes('toolbar'))
      ) {
        reject(`Duplicate editor placement for ${command.id}`);
      }
    }
    for (const key of ['commands', 'slots'] as const) {
      const list = definition.contributes[key];
      if (new Set(list.map(c => c.id)).size !== list.length) {
        reject(`Duplicate ${key}`);
      }
    }
    for (const flavour of definition.contributes.blockFlavours) {
      if (
        definition.tier !== 'internals' ||
        !flavour.startsWith(definition.id + ':')
      ) {
        reject(`Invalid block flavour ${flavour}`);
      }
    }
  });

export type Manifest = z.infer<typeof manifest>;

export type Platform = Manifest['platforms'][number];

export function resolvePlugins(
  plugins: Map<string, Manifest>,
  platform: Platform,
  version: string
) {
  const failures = new Map<string, string>();
  const order: string[] = [];
  const visiting = new Set<string>();
  const done = new Set<string>();
  const visit = (id: string): boolean => {
    if (done.has(id)) {
      return true;
    }
    const fail = (reason: string) => {
      failures.set(id, reason);
      return false;
    };
    if (failures.has(id)) {
      return false;
    }
    if (visiting.has(id)) {
      return fail(`Dependency cycle: ${[...visiting, id].join(' → ')}`);
    }
    const definition = plugins.get(id);
    if (!definition) {
      return false;
    }
    if (!resolveAPI(definition.apiVersion)) {
      return fail('Unsupported API version');
    }
    if (definition.engines && !satisfies(version, definition.engines.affine)) {
      return fail(`Requires AFFiNE ${definition.engines.affine}`);
    }
    if (
      !definition.platforms.includes(platform) &&
      !(
        ['ios', 'android'].includes(platform) &&
        definition.platforms.includes('mobile')
      )
    ) {
      return fail(`Unsupported platform: ${platform}`);
    }
    visiting.add(id);
    try {
      for (const [dep, range] of Object.entries(definition.dependencies)) {
        const target = plugins.get(dep);
        if (!target || !satisfies(target.version, range) || !visit(dep)) {
          return fail(
            failures.get(id) ??
              `Requires ${dep}@${range}: ${failures.get(dep) ?? 'unavailable'}`
          );
        }
      }
      done.add(id);
      order.push(id);
      return true;
    } finally {
      visiting.delete(id);
    }
  };
  plugins.forEach((_, id) => visit(id));
  return { order, failures };
}
