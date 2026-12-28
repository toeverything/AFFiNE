import { cssVar } from '@toeverything/theme';
import { cssVarV2 } from '@toeverything/theme/v2';
import { globalStyle, style } from '@vanilla-extract/css';

export const pageScrollRoot = style({
  width: '100%',
  height: '100%',
});

globalStyle(`${pageScrollRoot} > div > div:has(> .wrapper)`, {
  height: '100vh',
  overflowY: 'auto',
  overflowX: 'hidden',
  alignItems: 'flex-start',
  justifyContent: 'flex-start',
  paddingTop: '88px',
  paddingBottom: 0,
  boxSizing: 'border-box',
  '@media': {
    'screen and (max-width: 1024px)': {
      padding: '88px 20px 0',
    },
  },
});

globalStyle(`${pageScrollRoot} .wrapper`, {
  overflow: 'visible',
  height: 'auto',
  minHeight: '100%',
  flexShrink: 0,
  boxSizing: 'border-box',
  alignItems: 'flex-start',
  justifyContent: 'flex-start',
});

globalStyle(`${pageScrollRoot} .wrapper > :last-child`, {
  '@media': {
    'screen and (min-width: 1024px)': {
      flex: '0 1 670px',
      minWidth: 0,
      overflow: 'hidden',
    },
  },
});

globalStyle(`${pageScrollRoot} .content`, {
  paddingBottom: '48px',
  '@media': {
    'screen and (min-width: 1024px)': {
      marginLeft: 'clamp(40px, 8vw, 200px)',
      marginRight: '48px',
    },
    'screen and (max-width: 1024px)': {
      margin: '0 auto',
    },
  },
});

export const leftContentText = style({
  fontSize: cssVar('fontBase'),
  fontWeight: 400,
  lineHeight: '1.6',
  maxWidth: '548px',
});

export const mail = style({
  color: cssVar('linkColor'),
  textDecoration: 'none',
  ':visited': {
    color: cssVar('linkColor'),
  },
});

export const content = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '20px',
});

export const licenseKeyContainer = style({
  width: '100%',
  boxSizing: 'border-box',
  display: 'flex',
  justifyContent: 'space-between',
  alignItems: 'center',
  backgroundColor: cssVarV2('layer/background/secondary'),
  borderRadius: '4px',
  border: `1px solid ${cssVarV2('layer/insideBorder/blackBorder')}`,
  padding: '8px 10px',
  gap: '8px',
});

export const licenseKeyText = style({
  fontFamily:
    'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace',
  fontSize: cssVar('fontSm'),
  wordBreak: 'break-all',
  color: cssVarV2('text/primary'),
});

export const deliverySection = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '12px',
});

export const deliveryHeading = style({
  margin: 0,
  fontSize: cssVar('fontBase'),
  fontWeight: 600,
  lineHeight: '1.4',
  color: cssVarV2('text/primary'),
});

export const pathCard = style({
  display: 'flex',
  flexDirection: 'column',
  gap: '8px',
  padding: '12px 14px',
  borderRadius: '8px',
  border: `1px solid ${cssVarV2('layer/insideBorder/border')}`,
  backgroundColor: cssVarV2('layer/background/secondary'),
});

export const pathTitle = style({
  margin: 0,
  fontSize: cssVar('fontSm'),
  fontWeight: 600,
  lineHeight: '1.4',
  color: cssVarV2('text/primary'),
});

export const pathDesc = style({
  margin: 0,
  fontSize: cssVar('fontSm'),
  fontWeight: 400,
  lineHeight: '1.5',
  color: cssVarV2('text/secondary'),
});

export const codeRow = style({
  display: 'flex',
  alignItems: 'center',
  justifyContent: 'space-between',
  gap: '8px',
  padding: '6px 10px',
  borderRadius: '4px',
  border: `1px solid ${cssVarV2('layer/insideBorder/border')}`,
  backgroundColor: cssVarV2('layer/white'),
});

export const codeText = style({
  fontFamily:
    'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace',
  fontSize: cssVar('fontXs'),
  lineHeight: '1.5',
  wordBreak: 'break-all',
  color: cssVarV2('text/primary'),
});

export const requirementList = style({
  margin: 0,
  paddingLeft: '18px',
  display: 'flex',
  flexDirection: 'column',
  gap: '4px',
  fontSize: cssVar('fontSm'),
  lineHeight: '1.5',
  color: cssVarV2('text/primary'),
});

export const exclusiveNote = style({
  margin: 0,
  padding: '8px 10px',
  borderRadius: '4px',
  border: `1px solid ${cssVarV2('layer/insideBorder/border')}`,
  backgroundColor: cssVarV2('layer/white'),
  fontSize: cssVar('fontXs'),
  fontWeight: 500,
  lineHeight: '1.5',
  color: cssVarV2('text/secondary'),
});

export const icon = style({
  color: cssVarV2('icon/primary'),
  flexShrink: 0,
});
