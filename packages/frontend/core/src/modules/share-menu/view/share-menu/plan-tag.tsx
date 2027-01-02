import { ServerService } from '@affine/core/modules/cloud';
import { ServerDeploymentType } from '@affine/graphql';
import { useLiveData, useService } from '@toeverything/infra';

import { containerStyle } from './plan-tag.css';

export const PlanTag = () => {
  const { server } = useService(ServerService);
  const isSelfhosted = useLiveData(
    server.config$.selector(
      config => config.type === ServerDeploymentType.Selfhosted
    )
  );
  return (
    <div className={containerStyle}>
      {isSelfhosted ? 'Self-Hosted Team' : 'Pro'}
    </div>
  );
};
