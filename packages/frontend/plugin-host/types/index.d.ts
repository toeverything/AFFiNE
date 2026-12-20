import {
  StoreExtensionProvider,
  ViewExtensionProvider,
} from '@blocksuite/affine/ext-loader';
import type { ReactElement } from 'react';

export class PluginViewBridge extends ViewExtensionProvider {}

export class PluginStoreBridge extends StoreExtensionProvider {}

export function pluginSchemas(): import('@blocksuite/affine/store').BlockSchemaType[];

export function configurePluginHostModule(framework: import('@toeverything/infra').Framework): void;

export function bootPluginHost(
  platform: 'web' | 'ios' | 'android' | 'mobile' | 'desktop'
): Promise<void>;

export function PluginStartup(): ReactElement | null;

export function usePluginWorkspace(workspace: unknown): void;

export function PluginDocument(props: {
  workspace: unknown;
  id: string;
  readonly: boolean;
}): null;

export function PluginSettings(props?: { pluginId?: string }): ReactElement;

export function usePluginSettingsTabs(): {
  key: `plugin:${string}`;
  title: string;
  testId: string;
}[];

export function MobilePluginSheet(): ReactElement | null;

export function PluginSlot(props: {
  id: string;
  [key: string]: unknown;
}): ReactElement | null;

export function usePluginSlot(id: string): boolean;

export function usePluginRevision(): number;

export function useEditorRevision(): number;
