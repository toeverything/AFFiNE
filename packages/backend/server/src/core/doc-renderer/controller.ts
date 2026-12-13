import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

import { Controller, Get, Logger, Req, Res } from '@nestjs/common';
import type { Request, Response } from 'express';

import { Config, getRequestTrackerId, metrics } from '../../base';
import { Models } from '../../models';
import { type DocPreviewExposure, htmlSanitize } from '../../native';
import { Public } from '../auth';
import { DocReader } from '../doc';
import { PermissionService } from '../permission';
import { isMobileRequest } from '../utils/user-agent';

interface RenderOptions {
  title: string;
  summary: string;
  avatar?: string;
}

interface HtmlAssets {
  css: string[];
  js: string[];
  publicPath: string;
  gitHash: string;
  description: string;
}

const defaultAssets: HtmlAssets = {
  css: [],
  js: [],
  publicPath: '/',
  gitHash: '',
  description: '',
};

// TODO(@forehalo): reuse routes with frontend
const staticPaths = new Set([
  'all',
  'home',
  'search',
  'collection',
  'tag',
  'trash',
]);

const markdownType = new Set([
  'text/markdown',
  'application/markdown',
  'text/x-markdown',
]);

@Controller('/workspace')
export class DocRendererController {
  private readonly logger = new Logger(DocRendererController.name);
  private readonly webAssets: HtmlAssets = defaultAssets;
  private readonly mobileAssets?: HtmlAssets;

  constructor(
    private readonly doc: DocReader,
    private readonly models: Models,
    private readonly config: Config,
    private readonly permission: PermissionService
  ) {
    this.webAssets = this.readHtmlAssets(join(env.projectRoot, 'static'));
    const mobilePath = join(env.projectRoot, 'static/mobile');
    if (
      (env.selfhosted || env.namespaces.canary) &&
      existsSync(join(mobilePath, 'assets-manifest.json'))
    ) {
      this.mobileAssets = this.readHtmlAssets(mobilePath);
    }
  }

  private buildVisitorId(req: Request, workspaceId: string, docId: string) {
    const tracker = getRequestTrackerId(req);
    return createHash('sha256')
      .update(`${workspaceId}:${docId}:${tracker}`)
      .digest('hex');
  }

  @Public()
  @Get('/*path')
  async render(@Req() req: Request, @Res() res: Response) {
    let opts: RenderOptions | null = null;
    let previewExposure: DocPreviewExposure = 'denied';
    // /workspace/:workspaceId/{:docId | staticPaths}
    const [, , workspaceId, sub, ...rest] = req.path.split('/');
    const isWorkspace =
      workspaceId && sub && !staticPaths.has(sub) && rest.length === 0;
    const isDocPath = isWorkspace && workspaceId !== sub;

    if (
      isDocPath &&
      req.accepts().some(t => markdownType.has(t.toLowerCase()))
    ) {
      try {
        const docId = await this.doc.resolveStorageDocId(workspaceId, sub);
        const canReadMarkdown = await this.permission.canDoc({
          workspaceId,
          docId,
          action: 'Doc.Read',
        });
        if (!canReadMarkdown) {
          res.status(404).end();
          return;
        }

        const markdown = await this.doc.getDocMarkdown(
          workspaceId,
          docId,
          false
        );
        if (markdown) {
          res.setHeader('Content-Type', 'text/markdown; charset=utf-8');
          res.send(markdown.markdown);
          return;
        }
      } catch (e) {
        this.logger.error('failed to render markdown page', e);
      }

      res.status(404).end();
      return;
    }

    // /:workspaceId/:docId
    if (isWorkspace) {
      try {
        if (isDocPath) {
          const preview = await this.getPageContent(workspaceId, sub);
          opts = preview.options;
          previewExposure = preview.exposure;
        } else {
          const preview = await this.getWorkspaceContent(workspaceId);
          opts = preview.options;
          previewExposure = preview.exposure;
        }
        metrics.doc.counter('render').add(1);

        if (opts && isDocPath) {
          void this.models.workspaceAnalytics
            .recordDocView({
              workspaceId,
              docId: sub,
              visitorId: this.buildVisitorId(req, workspaceId, sub),
              isGuest: true,
            })
            .catch(error => {
              this.logger.warn(
                `Failed to record shared page view: ${workspaceId}/${sub}`,
                error as Error
              );
            });
        }
      } catch (e) {
        this.logger.error('failed to render page', e);
      }
    }

    res.setHeader('Content-Type', 'text/html');
    if (this.mobileAssets) {
      res.vary('User-Agent');
      res.vary('Sec-CH-UA-Mobile');
      res.vary('Sec-CH-UA-Platform');
    }
    const assets =
      this.mobileAssets && isMobileRequest(req.headers)
        ? this.mobileAssets
        : this.webAssets;
    const indexable = previewExposure === 'public_indexable';
    if (!indexable) {
      res.setHeader('X-Robots-Tag', 'noindex');
    }

    res.send(this._render(opts, assets, indexable));
  }

  private async getPageContent(
    workspaceId: string,
    docId: string
  ): Promise<{ options: RenderOptions | null; exposure: DocPreviewExposure }> {
    docId = await this.doc.resolveStorageDocId(workspaceId, docId);
    const exposure = await this.permission.docPreviewExposure({
      workspaceId,
      docId,
    });
    if (exposure !== 'denied') {
      return {
        options: await this.doc.getDocContent(workspaceId, docId),
        exposure,
      };
    }

    return { options: null, exposure };
  }

  private async getWorkspaceContent(
    workspaceId: string
  ): Promise<{ options: RenderOptions | null; exposure: DocPreviewExposure }> {
    const exposure = await this.permission.workspacePreviewExposure({
      workspaceId,
    });
    if (exposure === 'denied') return { options: null, exposure };

    const workspaceContent = await this.doc.getWorkspaceContent(workspaceId);

    if (workspaceContent) {
      return {
        options: {
          title: workspaceContent.name,
          summary: '',
          avatar: workspaceContent.avatarUrl,
        },
        exposure,
      };
    }

    return { options: null, exposure };
  }

  // @TODO(@forehalo): pre-compile html template to accelerate serializing
  _render(
    opts: RenderOptions | null,
    assets: HtmlAssets,
    indexable: boolean
  ): string {
    // TODO(@forehalo): how can we enable the type reference to @affine/env
    const envMeta: Record<string, any> = {
      publicPath: assets.publicPath,
      subPath: this.config.server.path,
      renderer: 'ssr',
    };

    if (env.selfhosted) {
      envMeta.isSelfHosted = true;
    }

    const title = opts?.title
      ? htmlSanitize(`${opts.title} | AFFiNE`)
      : 'AFFiNE';
    const summary = opts ? htmlSanitize(opts.summary) : assets.description;
    const image = opts?.avatar ?? 'https://affine.pro/og.jpeg';

    // TODO(@forehalo): parse assets/index.html
    return `<!DOCTYPE html>
<html>
  <head>
    <meta charset="utf-8" />
    <meta
      name="viewport"
      content="width=device-width, initial-scale=1, maximum-scale=1"
    />

    <meta name="mobile-web-app-capable" content="yes" />
    <meta name="apple-mobile-web-app-capable" content="yes" />
    <meta
      name="apple-mobile-web-app-status-bar-style"
      content="black-translucent"
    />
    ${env.selfhosted ? '' : '<meta name="apple-itunes-app" content="app-id=6736937980" />'}

    <title>${title}</title>
    <meta name="theme-color" content="#fafafa" />
    ${assets.publicPath.startsWith('/') ? '' : `<link rel="preconnect" href="${assets.publicPath}" />`}
    <link rel="manifest" href="/manifest.json" />
    <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />
    <link rel="icon" sizes="192x192" href="/favicon-192.png" />
    <link rel="shortcut icon" href="/favicon.ico?v=2" />
    <meta name="emotion-insertion-point" content="" />
    ${indexable ? '' : '<meta name="robots" content="noindex, nofollow" />'}
    <meta
      name="twitter:title"
      content="${title}"
    />
    <meta name="twitter:description" content="${summary}" />
    <meta name="twitter:site" content="@AffineOfficial" />
    <meta name="twitter:image" content="${image}" />
    <meta property="og:title" content="${title}" />
    <meta property="og:description" content="${summary}" />
    <meta property="og:image" content="${image}" />
    ${Object.entries(envMeta)
      .map(([key, val]) => `<meta name="env:${key}" content="${val}" />`)
      .join('\n')}
    ${assets.css.map(url => `<link rel="stylesheet" href="${url}" crossorigin />`).join('\n')}
  </head>
  <body>
    <div id="app" data-version="${assets.gitHash}"></div>
    ${assets.js.map(url => `<script src="${url}" crossorigin></script>`).join('\n')}
  </body>
</html>
    `;
  }

  /**
   * Should only be called at startup time
   */
  private readHtmlAssets(path: string): HtmlAssets {
    const manifestPath = join(path, 'assets-manifest.json');

    try {
      const assets: HtmlAssets = JSON.parse(
        readFileSync(manifestPath, 'utf-8')
      );

      const publicPath = env.selfhosted ? '/' : assets.publicPath;

      assets.publicPath = publicPath;
      assets.js = assets.js.map(path => publicPath + path);
      assets.css = assets.css.map(path => publicPath + path);

      return assets;
    } catch (e) {
      if (env.prod) {
        throw e;
      } else {
        return defaultAssets;
      }
    }
  }
}
