#!/usr/bin/env node
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { resolve } from 'node:path';

const root = resolve(import.meta.dirname, '../..');
const usage = `Usage:
  npm run dev:profile -- --binary FILE --qualified-receipt FILE
  npm run dev:harness -- <startup|automation-ready> --binary FILE --qualified-receipt FILE
  npm run dev:receipt -- FILE
  npm run dev:artifact -- <run-id>
  npm run dev:check -- [--worktree PATH]
  npm run dev:ci -- <branch> [options]
  npm run dev:ci-watch -- <run-id>

Profile runs in the foreground on Linux with a private display and sink.
Harness prints a typed receipt. Receipt saves a projection under .cache/evidence.
Use an independently obtained, passing Linux installed CI receipt for launch.`;

function run(command, args, unit) {
  const child = spawn(command, args, {
    cwd: root,
    stdio: unit ? ['ignore', 'inherit', 'ignore'] : 'inherit',
  });
  let stopping = false;
  let closed = false;
  const stopUnit = attempts => {
    if (closed) return;
    const stopper = spawn('systemctl', ['--user', 'stop', unit], { stdio: 'ignore' });
    // Ctrl-C can arrive while the transient unit is still being registered.
    // RuntimeMaxSec also bounds the service if the manager is unreachable.
    stopper.on('error', () => {});
    stopper.on('close', code => {
      if (!closed && code !== 0 && attempts > 1) {
        setTimeout(() => stopUnit(attempts - 1), 250).unref();
      }
    });
  };
  const stop = () => {
    if (stopping) return;
    stopping = true;
    stopUnit(20);
  };
  if (unit) {
    process.on('SIGINT', stop);
    process.on('SIGTERM', stop);
  }
  const clear = () => {
    if (unit) {
      process.off('SIGINT', stop);
      process.off('SIGTERM', stop);
    }
  };
  child.on('error', () => {
    console.error('Could not start the requested dev task.');
    process.exitCode = 1;
  });
  child.on('close', code => {
    closed = true;
    clear();
    if (unit && code !== 0 && !stopping) {
      console.error('The isolated task failed. Check the qualification receipt and Linux user systemd/Weston/PulseAudio prerequisites.');
    }
    process.exitCode = stopping ? 130 : code ?? 1;
  });
}

const [task, ...args] = process.argv.slice(2);
const worker = resolve(root, 'scripts/dev/isolated-task.py');
if (!task || ['--help', '-h'].includes(task)) {
  console.log(usage);
} else if (['artifact', 'check', 'ci', 'ci-watch'].includes(task)) {
  run(resolve(root, 'scripts/burrata-dev'), [task, ...args]);
} else if (task === 'receipt') {
  run('python3', ['-I', '-B', worker, task, ...args.map(arg => resolve(arg))]);
} else if (['profile', 'harness'].includes(task)) {
  if (args.includes('--help') || args.includes('-h')) {
    console.log(usage);
  } else if (process.platform !== 'linux') {
    console.error('Isolated dev tasks require Linux.');
    process.exitCode = 2;
  } else {
    // Validate arguments before allocating a transient systemd unit.
    const cases = new Set(['startup', 'automation-ready']);
    const selected = task === 'harness' ? args.shift() : 'automation-ready';
    const count = args.length;
    const inputs = new Map();
    while (args.length >= 2) {
      const flag = args.shift();
      const path = args.shift();
      if (!['--binary', '--qualified-receipt'].includes(flag) || inputs.has(flag) || path.startsWith('-')) break;
      inputs.set(flag, resolve(path));
    }
    if (!cases.has(selected) || count !== 4 || inputs.size !== 2 || args.length) {
      console.error(usage);
      process.exitCode = 2;
    } else {
      const unit = `burrata-dev-${randomUUID()}.service`;
      run('systemd-run', [
        '--user', '--wait', '--pipe', '--collect', '--quiet', '--service-type=exec',
        `--unit=${unit}`, '--property=KillMode=control-group',
        '--property=UMask=0077', '--property=RuntimeMaxSec=300', '--property=TimeoutStopSec=20',
        'python3', '-I', '-B', worker, task, selected,
        inputs.get('--binary'), inputs.get('--qualified-receipt'),
      ], unit);
    }
  }
} else {
  console.error(usage);
  process.exitCode = 2;
}
