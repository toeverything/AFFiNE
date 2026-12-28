import { cssVar } from '@toeverything/theme';
import { cssVarV2 } from '@toeverything/theme/v2';
import { style } from '@vanilla-extract/css';

export const paymentMethod = style({
  marginTop: '24px',
});

export const planCard = style({
  display: 'flex',
  flexDirection: 'column',
  padding: '12px',
  border: `1px solid ${cssVarV2('layer/insideBorder/border')}`,
  backgroundColor: cssVarV2('layer/white'),
  borderRadius: '8px',
});

export const container = style({
  display: 'flex',
  justifyContent: 'space-between',
});

export const currentPlan = style({
  flex: '1 0 0',
});

export const planPrice = style({
  fontSize: cssVar('fontH6'),
  fontWeight: 600,
  display: 'flex',
  gap: '4px',
  margin: '0px 4px',
  justifyContent: 'center',
  height: '100%',
  alignItems: 'center',
  selectors: {
    '&.hidden': {
      visibility: 'hidden',
    },
  },
});

export const buttonContainer = style({
  display: 'flex',
  justifyContent: 'flex-end',
  marginTop: '12px',
  selectors: {
    '&.left': {
      justifyContent: 'flex-start',
    },
  },
});
export const activeButton = style({
  marginTop: '8px',
});
export const uploadButton = style({
  marginTop: '8px',
  marginRight: '9px',
});

export const seat = style({
  fontSize: cssVar('fontXs'),
  fontWeight: 400,
});

export const activateModalContent = style({
  padding: '0',
  display: 'flex',
  flexDirection: 'column',
  gap: '12px',
  marginTop: '12px',
  marginBottom: '20px',
});

export const tips = style({
  color: cssVarV2('text/secondary'),
  fontSize: cssVar('fontSm'),
});

export const footer = style({
  marginTop: 'auto',
  marginBottom: '0',
  display: 'flex',
  alignItems: 'center',
  paddingTop: '20px',
  justifyContent: 'space-between',
});

export const rightActions = style({
  display: 'flex',
  gap: '20px',
});

export const metaBadges = style({
  display: 'flex',
  flexWrap: 'wrap',
  gap: '6px',
  marginTop: '6px',
});

export const metaBadge = style({
  display: 'inline-flex',
  alignItems: 'center',
  padding: '2px 8px',
  borderRadius: '4px',
  fontSize: cssVar('fontXs'),
  fontWeight: 500,
  color: cssVarV2('text/secondary'),
  backgroundColor: cssVarV2('layer/background/secondary'),
  border: `1px solid ${cssVarV2('layer/insideBorder/border')}`,
});

export const metaOrg = style({
  marginTop: '6px',
  fontSize: cssVar('fontXs'),
  color: cssVarV2('text/secondary'),
});

export const ossCtaLink = style({
  display: 'inline-flex',
  alignItems: 'center',
  justifyContent: 'center',
  height: '32px',
  padding: '0 16px',
  marginTop: '8px',
  borderRadius: '8px',
  backgroundColor: cssVarV2('button/primary'),
  color: cssVarV2('button/pureWhiteText'),
  fontSize: cssVar('fontSm'),
  fontWeight: 500,
  textDecoration: 'none',
  cursor: 'pointer',
});
