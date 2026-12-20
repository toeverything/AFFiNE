import * as loader from '@blocksuite/affine/ext-loader';
import * as std from '@blocksuite/affine/std';
import * as inline from '@blocksuite/affine/std/inline';
import * as store from '@blocksuite/affine/store';
import * as signals from '@preact/signals-core';
import * as infra from '@toeverything/infra';
import * as lit from 'lit';
import * as litStatic from 'lit/static-html.js';
import * as react from 'react';
import * as jsx from 'react/jsx-runtime';
import * as client from 'react-dom/client';
import * as yjs from 'yjs';
import * as zod from 'zod';

export const modules = Object.freeze({
  react,
  'react-dom/client': client,
  'react/jsx-runtime': jsx,
  lit,
  'lit/static-html.js': litStatic,
  yjs,
  '@preact/signals-core': signals,
  '@toeverything/infra': infra,
  '@blocksuite/affine/ext-loader': loader,
  '@blocksuite/affine/store': store,
  '@blocksuite/affine/std': std,
  '@blocksuite/affine/std/inline': inline,
  zod,
});
