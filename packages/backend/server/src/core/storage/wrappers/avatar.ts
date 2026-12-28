import { Injectable, Logger } from '@nestjs/common';

import type { BlobInputType, PutObjectMetadata } from '../../../base';
import { Config, OnEvent, toBuffer, URLHelper } from '../../../base';
import { StorageRuntimeProvider } from '../../storage-runtime';

@Injectable()
export class AvatarStorage {
  private readonly logger = new Logger(AvatarStorage.name);

  get config() {
    return this.AFFiNEConfig.storages.avatar;
  }

  constructor(
    private readonly AFFiNEConfig: Config,
    private readonly url: URLHelper,
    private readonly rt: StorageRuntimeProvider
  ) {}

  isLocalStorage() {
    return this.rt.isLocalStorage('avatar');
  }

  async put(key: string, blob: BlobInputType, metadata?: PutObjectMetadata) {
    await this.rt.putObject('avatar', key, await toBuffer(blob), metadata);
    return this.publicLink(key);
  }

  private publicLink(key: string) {
    const link = this.config.publicPath + key;
    return link.startsWith('/') ? this.url.link(link) : link;
  }

  get(key: string) {
    return this.rt.getObject('avatar', key);
  }

  async deleteOwned(userId: string, link?: string | null, keepKey?: string) {
    if (!link) return;

    const avatar = URL.parse(link);
    const prefix = URL.parse(this.publicLink(''));
    const path = this.config.publicPath;
    const siteRelative = path.startsWith('/') && !path.startsWith('//');
    if (
      !avatar ||
      !prefix ||
      avatar.href !== link ||
      avatar.username ||
      avatar.password ||
      avatar.search ||
      avatar.hash ||
      !['http:', 'https:'].includes(avatar.protocol) ||
      (avatar.origin !== prefix.origin &&
        !(siteRelative && this.url.allowedOrigins.includes(avatar.origin))) ||
      !avatar.pathname.startsWith(prefix.pathname)
    ) {
      this.logger.debug('Skip avatar deletion for an unrecognized URL');
      return;
    }

    const key = avatar.pathname.slice(prefix.pathname.length);
    // Match the native avatar key format before comparing its owner.
    const owner = /^([a-zA-Z0-9_-]{1,64})-avatar-[0-9]+$/.exec(key)?.[1];
    if (owner !== userId) {
      this.logger.debug('Skip avatar deletion for an unowned key');
      return;
    }
    if (key !== keepKey) {
      await this.rt.deleteObject('avatar', key);
    }
  }

  @OnEvent('user.deleted')
  async onUserDeleted(user: Events['user.deleted']) {
    await this.deleteOwned(user.id, user.avatarUrl);
  }
}
