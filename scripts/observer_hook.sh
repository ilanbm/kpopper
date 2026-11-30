#!/bin/sh
# The observer hook never installs a runtime or launches a model.
exec sh "$(dirname "$0")/hook.sh" observer_hook.py "$@"
