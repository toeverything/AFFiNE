import { ServerDeploymentType, type ServerFeature } from './schema';

/**
 * Edition flags broadcast by 0.27.6+ self-hosted servers on `ServerConfig.features`.
 * Kept outside `schema.ts` so the frozen v0.27.5 GraphQL oracle contract stays intact.
 */
export const SelfhostedEditionFeature = {
  SelfhostedOss: 'SelfhostedOss',
  SelfhostedPro: 'SelfhostedPro',
} as const;

export type SelfhostedEditionFeature =
  (typeof SelfhostedEditionFeature)[keyof typeof SelfhostedEditionFeature];

export type ServerFeatureLike =
  | ServerFeature
  | SelfhostedEditionFeature
  | string;

export interface ServerCapabilityConfig {
  type?: ServerDeploymentType | string | null;
  features?: readonly ServerFeatureLike[] | null;
}

/**
 * Returns true only when the server runs in self-hosted mode and advertises
 * `SelfhostedOss` without `SelfhostedPro`.
 *
 * Legacy `0.27.5` self-hosted servers (which advertise neither flag) and cloud
 * servers both return false.
 */
export function isFreeSelfhostedOss(
  config?: ServerCapabilityConfig | null
): boolean {
  if (!config || config.type !== ServerDeploymentType.Selfhosted) {
    return false;
  }
  const features = config.features;
  if (!features) {
    return false;
  }
  return (
    features.includes(SelfhostedEditionFeature.SelfhostedOss) &&
    !features.includes(SelfhostedEditionFeature.SelfhostedPro)
  );
}
