// Run every suite even if an earlier suite misses the speed target.
const { spawnSync } = require('node:child_process')

for (const suite of ['original', 'rotating', 'shuffled', 'unique']) {
  const args = [require.resolve(suite === 'unique' ? './unique.cjs' : './index.cjs'), '--check']
  if (suite === 'rotating' || suite === 'shuffled') args.push('--' + suite)
  console.log('Checking', suite, 'inputs')
  const result = spawnSync(process.execPath, args, { stdio: 'inherit' })
  if (result.error) throw result.error
  if (result.status !== 0) process.exitCode = 1
}
