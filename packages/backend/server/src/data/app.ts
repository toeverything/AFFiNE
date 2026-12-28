import { Module, type OnModuleInit } from '@nestjs/common';
import { PrismaClient } from '@prisma/client';

import { FunctionalityModules } from '../app.module';
import { ServerConfigModule } from '../core/config';
import { CreateCommand } from './commands/create';
import { CutoverCommand } from './commands/cutover';
import { ImportConfigCommand } from './commands/import';
import { RootSourceCommand } from './commands/root-source';
import { RevertCommand, RunCommand } from './commands/run';
import { DisableIncompleteManagedProfiles1790300000000 } from './migrations/1790300000000-disable-incomplete-managed-profiles';

@Module({
  imports: [...FunctionalityModules, ServerConfigModule],
  providers: [
    CreateCommand,
    CutoverCommand,
    RunCommand,
    RevertCommand,
    ImportConfigCommand,
    RootSourceCommand,
  ],
})
export class CliAppModule {}

@Module({ imports: [CliAppModule] })
export class MigrationCliAppModule implements OnModuleInit {
  constructor(private readonly db: PrismaClient) {}

  async onModuleInit() {
    if (!env.selfhosted) return;

    // A fresh install runs blob admission before Prisma creates app_configs.
    const [schema] = await this.db.$queryRaw<Array<{ exists: boolean }>>`
      SELECT to_regclass('public.app_configs') IS NOT NULL AS "exists"
    `;
    if (schema?.exists) {
      // Runtime bootstrap validates profiles before the data migrations run.
      await DisableIncompleteManagedProfiles1790300000000.up(this.db);
    }
  }
}
