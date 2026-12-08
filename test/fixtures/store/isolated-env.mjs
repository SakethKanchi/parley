// Store fixtures pass their configuration explicitly. Keep application boot out of the fixture process.
export function resolve(specifier, context, nextResolve) {
  if (specifier === '../config/env.js' && context.parentURL?.endsWith('/src/store/secrets.js')) {
    return {
      url: 'data:text/javascript,export const config = undefined; export function resolveEnvFile() { throw new Error("Pass a fixture path"); }',
      shortCircuit: true,
    };
  }
  return nextResolve(specifier, context);
}
