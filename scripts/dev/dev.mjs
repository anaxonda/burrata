#!/usr/bin/env node
import { execFile, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { promisify } from 'node:util';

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

const memoryMaxMiB = 2500;
const memoryHighMiB = memoryMaxMiB - 512;
const hostReserveMiB = 3 * 1024;
const stopBudgetSeconds = 28;
const control = promisify(execFile);

function admitLaunch(readMemory) {
  const available = Number(/^MemAvailable:[ \t]+([0-9]+)[ \t]+kB[ \t]*$/m.exec(readMemory())?.[1]);
  if (!Number.isSafeInteger(available)) throw new Error('Could not read Linux MemAvailable.');
  if (available < (memoryMaxMiB + hostReserveMiB) * 1024) {
    throw new Error(`Isolated launch needs ${memoryMaxMiB + hostReserveMiB} MiB available to preserve the host reserve.`);
  }
}

async function stopUnit(unit) {
  // A failed stop can mean the starter has exited but systemd is still
  // registering this exact unit. Keep trying even after the starter closes.
  const deadline = performance.now() + stopBudgetSeconds * 1000;
  for (;;) {
    const remaining = deadline - performance.now();
    if (remaining <= 0) return false;
    try {
      // A successful blocking stop confirms the named unit's stop job finished.
      await control('systemctl', ['--user', 'stop', unit], {
        timeout: Math.ceil(remaining), killSignal: 'SIGKILL', maxBuffer: 16 * 1024,
      });
      return true;
    } catch {
      await delay(Math.max(0, Math.min(250, deadline - performance.now())));
    }
  }
}

function run(command, args, unit) {
  const child = spawn(command, args, { cwd: root, stdio: unit ? ['ignore', 'inherit', 'ignore'] : 'inherit' });
  let closed = false;
  let stopping = false;
  const clear = () => {
    if (unit) {
      process.off('SIGINT', stop);
      process.off('SIGTERM', stop);
    }
  };
  const stop = async () => {
    if (stopping) return;
    stopping = true;
    const stopped = await stopUnit(unit);
    if (!stopped) {
      console.error(`Cleanup could not confirm that ${unit} stopped within ${stopBudgetSeconds} seconds. The unit has a runtime limit.`);
    }
    // Only the original starter handle is signalled here, never an app PID.
    if (!closed) child.kill('SIGKILL');
    clear();
    process.exitCode = stopped ? 130 : 1;
  };
  if (unit) {
    process.on('SIGINT', stop);
    process.on('SIGTERM', stop);
  }
  child.on('error', () => {
    if (!stopping) console.error('Could not start the requested dev task.');
  });
  child.on('close', code => {
    closed = true;
    if (stopping) return;
    clear();
    if (unit && code !== 0) {
      console.error('The isolated task failed. Check the qualification receipt and Linux user systemd/Weston/PulseAudio prerequisites.');
    }
    process.exitCode = code ?? 1;
  });
}

export function main(argv, readMemory = () => readFileSync('/proc/meminfo', 'utf8')) {
  const [task, ...args] = argv;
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
        try {
          admitLaunch(readMemory);
        } catch (error) {
          console.error(error.code ? 'Could not read Linux MemAvailable.' : error.message);
          process.exitCode = 2;
          return;
        }
        const unit = `burrata-dev-${randomUUID()}.service`;
        run('systemd-run', [
          '--user', '--wait', '--pipe', '--collect', '--quiet', '--service-type=exec',
          `--unit=${unit}`, '--property=KillMode=control-group',
          `--property=MemoryHigh=${memoryHighMiB}M`, `--property=MemoryMax=${memoryMaxMiB}M`,
          '--property=MemorySwapMax=0',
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
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main(process.argv.slice(2));
}
