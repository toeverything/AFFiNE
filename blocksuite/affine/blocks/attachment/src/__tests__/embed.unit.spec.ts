import type { AttachmentBlockModel } from '@blocksuite/affine-model';
import { Container } from '@blocksuite/global/di';
import { describe, expect, it } from 'vitest';

import {
  AttachmentDrawioEmbedExtension,
  AttachmentEmbedConfigExtension,
  AttachmentEmbedConfigIdentifier,
} from '../embed';

const drawioConfig = (container: Container) =>
  container.provider().getAll(AttachmentEmbedConfigIdentifier).get('drawio');

const renderedEmbedUrl = (container: Container) => {
  const model = { props: { name: 'flow.drawio' } } as AttachmentBlockModel;
  const result = drawioConfig(container)?.render?.(model, 'blob:x');
  return result?.values.find(
    value => typeof value === 'string' && value.startsWith('http')
  );
};

describe('draw.io embed config', () => {
  it('is not registered by default', () => {
    const container = new Container();
    AttachmentEmbedConfigExtension().setup(container);
    expect(drawioConfig(container)).toBeUndefined();
  });

  it('renders with the configured draw.io server', () => {
    const container = new Container();
    AttachmentEmbedConfigExtension().setup(container);
    AttachmentDrawioEmbedExtension('https://drawio.example.com/').setup(
      container
    );
    expect(renderedEmbedUrl(container)).toBe('https://drawio.example.com/');
    // the other built-in configs are kept
    expect(
      container.provider().getAll(AttachmentEmbedConfigIdentifier).size
    ).toBeGreaterThan(1);
  });
});
