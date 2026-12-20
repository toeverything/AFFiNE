// Core consumes the declarations to avoid a project-reference cycle. Check
// each entry against its consumer-facing contract when typechecking the host.
import * as desktop from '../src/desktop';
import * as renderer from '../src/index';
import * as preload from '../src/preload';
import * as search from '../src/search';
import * as snapshot from '../src/snapshot';
import type * as Desktop from '../types/desktop';
import type * as Renderer from '../types/index';
import type * as Preload from '../types/preload';
import type * as Search from '../types/search';
import type * as Snapshot from '../types/snapshot';

desktop satisfies typeof Desktop;
preload satisfies typeof Preload;
renderer satisfies typeof Renderer;
search satisfies typeof Search;
snapshot satisfies typeof Snapshot;
