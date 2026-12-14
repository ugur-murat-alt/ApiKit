"""Independent real Chromium capability probe; no app/provider acceptance."""
import argparse
import hashlib
import importlib.metadata
import json
from pathlib import Path
import subprocess
import time

from playwright.sync_api import sync_playwright

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--chromium-binary', required=True)
parser.add_argument('--report', required=True)
args = parser.parse_args()
binary = Path(args.chromium_binary).resolve()
started = time.monotonic()
with binary.open('rb') as source:
    binary_hash = hashlib.file_digest(source, 'sha256').hexdigest()
version = subprocess.run([binary, '--version'], capture_output=True, timeout=10, check=True).stdout.decode().strip()
report = {
    'schema': 'apikit.identity.browser_environment.v1',
    'scope': 'independent_native_browser_capability_only',
    'status': 'blocked', 'browser_verified': False, 'full_e1_acceptance': False,
    'browser_version': version, 'browser_binary_sha256': binary_hash,
    'probe_source_sha256': hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
    'playwright_version': importlib.metadata.version('playwright'),
    'isolated_profile': True, 'chromium_sandbox': True,
    'global_trust_changed': False, 'no_sandbox_flag': False,
    'dom_javascript_executed': False,
}
try:
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=str(binary), headless=True,
            chromium_sandbox=True, timeout=30000, args=['--disable-dev-shm-usage'])
        try:
            page = browser.new_page(ignore_https_errors=False)
            page.set_content("<button id='run'>Run</button><output id='state'>waiting</output>"
                             "<script>run.onclick=()=>state.textContent='passed'</script>")
            page.click('#run')
            assert page.text_content('#state') == 'passed'
            report.update(status='passed', browser_verified=True, dom_javascript_executed=True)
        finally:
            browser.close()
except Exception as error:
    report['error_type'] = type(error).__name__
    text = str(error)
    report['observed_launch_no_sandbox_flag'] = '--no-sandbox' in text
    report['observed_failures'] = []
    if 'process_singleton_posix.cc' in text and 'Operation not permitted' in text:
        report['observed_failures'].append('process_singleton_posix socket: Operation not permitted')
    if 'ptrace' in text and 'Operation not permitted' in text:
        report['observed_failures'].append('ptrace: Operation not permitted')
    if 'Target page, context or browser has been closed' in text:
        report['observed_failures'].append('browser process exited before DOM execution')
finally:
    report['elapsed_ms'] = round((time.monotonic()-started)*1000,3)
    destination = Path(args.report)
    destination.write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps(report), flush=True)
