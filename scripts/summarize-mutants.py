#!/usr/bin/env python3
"""Combine cargo-mutants shard artifacts and report incomplete or failed shards."""

import os
from pathlib import Path
import sys


def main():
    root = Path(sys.argv[1])
    # Keep the original single-matrix invocation working.
    groups = [argument.split('=', 1) if '=' in argument else ('mutants', argument)
              for argument in sys.argv[2:]]
    output = Path('mutants.out')
    output.mkdir(exist_ok=True)
    outcomes = {name: [] for name in ('caught', 'missed', 'timeout', 'unviable')}
    errors = []
    for prefix, count in groups:
        for shard in range(int(count)):
            artifact = root / f'{prefix}-{shard}'
            status = artifact / 'mutants-exit-code.txt'
            code = status.read_text().strip() if status.is_file() else None
            if code == '4':
                errors.append(f'{prefix} shard {shard}: unmutated baseline failed; no mutations were tested. See its job log.')
            elif code not in ('0', '2', '3'):
                errors.append(f'{prefix} shard {shard} failed or did not finish. See its job log.')
            for name, lines in outcomes.items():
                source = artifact / 'mutants.out' / f'{name}.txt'
                if source.is_file():
                    lines.extend(line for line in source.read_text().splitlines() if line.strip())
    summary = ['## Mutation testing', '', '| Outcome | Count |', '| --- | ---: |']
    for name, lines in outcomes.items():
        (output / f'{name}.txt').write_text(''.join(line + '\n' for line in lines))
        summary.append(f'| {name.capitalize()} | {len(lines)} |')
    summary.extend(['', '### Every missed mutant', '', '```text'])
    summary.extend(outcomes['missed'] or ['None.'])
    summary.extend(['```', '', 'Missed mutants are advisory.'])
    if os.environ.get('MATRIX_RESULT') != 'success':
        errors.append('A shard matrix did not succeed. See its job logs.')
    if errors:
        summary.extend(['', 'Counts may be incomplete.', '', *errors])
    with Path(os.environ['GITHUB_STEP_SUMMARY']).open('a') as destination:
        destination.write('\n'.join(summary) + '\n')
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == '__main__':
    sys.exit(main())
