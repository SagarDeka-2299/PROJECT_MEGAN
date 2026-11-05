import clsx, { type ClassValue } from 'clsx';

/** Join class names (falsy ones dropped). */
export const cn = (...v: ClassValue[]) => clsx(v);
