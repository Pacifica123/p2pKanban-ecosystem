/** The session contract has no image field. Derive a decorative initial from current identity. */
export function accountInitial(displayName?: string | null, email?: string | null): string {
  const identity = displayName?.trim() || email?.trim() || '?';
  return Array.from(identity.toUpperCase())[0] || '?';
}
