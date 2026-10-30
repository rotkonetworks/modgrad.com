| case | what | online | local | wandb | notes (modgrad) |
|---|---|---|---|---|---|
| 01_basic_loop | init(project,name,group,tags,notes,config=argparse) + log(step=,commit=False) + summary + finish | PASS | PASS | PASS |  |
| 02_context_manager | with wandb.init() as run: run.log(...) ; exception inside -> exit_code 1 | PASS | PASS | PASS |  |
| 03_resume_id | init(id=...), finish, then init(id=..., resume='allow') continues the step count; run.resumed | FAIL | FAIL | SKIP | AttributeError: 'Run' object has no attribute 'resumed' |
| 04_config_access | wandb.config.x attribute access/assignment, update(), setdefaults, allow_val_change, as_dict | PASS | PASS | PASS |  |
| 05_define_metric | define_metric(step_metric=, summary='min'/'max', glob) and the summary it implies | SILENT-DROP | SILENT-DROP | PASS | summary='min': {'val/acc': 0.7, 'val/loss': 0.6}; summary='max'; step_metric recorded: nowhere in config/meta/events |
| 06_table | wandb.Table(columns, data) + add_data, logged; dataframe table | PASS | PASS | PASS |  |
| 07_image | wandb.Image(numpy HxWx3 uint8, caption=), a list of Images (Lightning's log_image), PIL image | SILENT-DROP | SILENT-DROP | PASS | list of images stored; PIL image stored |
| 08_histogram | wandb.Histogram(np array), Histogram(np_histogram=), raw numpy array and torch tensor | PASS | PASS | PASS |  |
| 09_plot | wandb.plot.line / scatter / bar / histogram / line_series / confusion_matrix | FAIL | FAIL | PASS | AttributeError: module 'modgrad' has no attribute 'plot' |
| 10_artifact | wandb.Artifact add_file/add_dir + log_artifact + use_artifact(...).download() | FAIL | FAIL | SKIP | AttributeError: 'str' object has no attribute 'download' |
| 11_watch_torch | wandb.watch(model, log='all', log_freq=1) on a tiny CPU torch model | SILENT-DROP | SILENT-DROP | PASS | parameter stats (log='all') |
| 12_hf_trainer | HF Trainer(report_to='wandb') with a tiny from-config model (script swapped the import only) | FAIL | FAIL | PASS | wandb.errors.errors.UsageError: No API key configured. Use `wandb login` to log in. |
| 13_lightning | Lightning Trainer(logger=WandbLogger(project=...)) (script swapped the import only) | FAIL | FAIL | PASS | wandb.errors.errors.UsageError: No API key configured. Use `wandb login` to log in. |
| 14_api_read | wandb.Api().runs('<project>'), api.run(path), run.history(), run.summary, run.config | FAIL | FAIL | SKIP | AttributeError: module 'modgrad' has no attribute 'Api' |
| 15_env_vars | WANDB_PROJECT / WANDB_NAME / WANDB_RUN_GROUP / WANDB_TAGS / WANDB_NOTES / WANDB_JOB_TYPE / WANDB_RUN_ID / WANDB_ENTITY | FAIL | FAIL | PASS | AssertionError: None |
| 16_env_offline_dir_silent | WANDB_MODE=offline + WANDB_DIR=<dir> + WANDB_SILENT=true: written under WANDB_DIR, nothing printed | SILENT-DROP | SILENT-DROP | PASS | run under WANDB_DIR: found: ['obs/runs/compat/offline-dir']; WANDB_SILENT: no stderr: modgrad: run compat/offline-dir -> obs/runs/compat/offline-dir (view: modgrad-se |
| 17_disabled | WANDB_MODE=disabled: every call is a no-op, nothing raises, nothing stored | PASS | PASS | PASS |  |
| 18_sweep_agent | wandb.sweep(grid config) + wandb.agent(sweep_id, function=train, count=3); train reads wandb.config | FAIL | FAIL | SKIP | AttributeError: module 'modgrad' has no attribute 'sweep' |
| 19_log_values | log(): nested dicts, numpy/torch scalars, None/NaN, strings, '_step' key, wandb.log(commit=False) then wandb.log() | PASS | PASS | PASS |  |
| 20_run_attrs | run attributes people read/write: name setter, tags/notes setters, start_time, resumed, settings, project_url, sweep_id, _label | FAIL | FAIL | PASS | AttributeError: 'Run' object has no attribute 'start_time' |
| 21_alert_save | wandb.alert(level=AlertLevel.WARN), wandb.save('*.ckpt', policy='end'), run.log_code() | SILENT-DROP | SILENT-DROP | PASS | saved file stored: ['arrays.jsonl', 'config.json', 'events.jsonl', 'metrics.jsonl', 'summary.json'] |
| 22_misc_api | wandb.require, wandb.Settings(...), wandb.login(key=), wandb.errors.*, wandb.sdk / wandb.wandb_run imports | FAIL | FAIL | PASS | AttributeError: module 'modgrad' has no attribute 'require' |
| 23_reinit_loop | several runs in one process: for seed in ...: wandb.init(reinit=True) ... run.finish() | PASS | PASS | PASS |  |
| 24_media_other | wandb.Html, wandb.Audio(np), wandb.Video(np), wandb.Object3D, wandb.Molecule/Plotly references | SILENT-DROP | SILENT-DROP | PASS | html; audio; video |
| 25_summary_semantics | summary: last value of logged scalars, explicit override wins, nested dict update, numpy value | PASS | PASS | PASS |  |

- online: PASS 9, SILENT-DROP 6, FAIL 10
- local: PASS 9, SILENT-DROP 6, FAIL 10
- wandb: PASS 21, SKIP 4

    01_basic_loop [online] PASS        config from argparse -- {'batch_size': 32, 'lr': 0.0003}
    01_basic_loop [online] PASS        steps 0..4 -- [0, 1, 2, 3, 4]
    01_basic_loop [online] PASS        commit=False merged into one step
    01_basic_loop [online] PASS        display name -- basic
    01_basic_loop [online] PASS        group/tags/notes/job_type
    01_basic_loop [online] PASS        summary set explicitly -- {'best_acc': 0.4, 'exit_code': 0, 'final_loss': 0.2, 'train/acc': 0.4, 'train/loss': 0.2}
    01_basic_loop [online] PASS        finished
    01_basic_loop [local] PASS        config from argparse -- {'batch_size': 32, 'lr': 0.0003}
    01_basic_loop [local] PASS        steps 0..4 -- [0, 1, 2, 3, 4]
    01_basic_loop [local] PASS        commit=False merged into one step
    01_basic_loop [local] PASS        display name -- basic
    01_basic_loop [local] PASS        group/tags/notes/job_type
    01_basic_loop [local] PASS        summary set explicitly -- {'best_acc': 0.4, 'exit_code': 0, 'final_loss': 0.2, 'train/acc': 0.4, 'train/loss': 0.2}
    01_basic_loop [local] PASS        finished
    02_context_manager [online] PASS        run stored + finished
    02_context_manager [online] PASS        exception -> exit_code 1 -- {'exit_code': 1, 'x': 1.0}
    02_context_manager [local] PASS        run stored + finished
    02_context_manager [local] PASS        exception -> exit_code 1 -- {'exit_code': 1, 'x': 1.0}
    04_config_access [online] PASS        config stored -- {'epochs': 3, 'lr': 0.2, 'model': {'depth': 2}, 'seed': 0, 'warmup': 10}
    04_config_access [local] PASS        config stored -- {'epochs': 3, 'lr': 0.2, 'model': {'depth': 2}, 'seed': 0, 'warmup': 10}
    05_define_metric [online] SILENT-DROP summary='min' -- {'val/acc': 0.7, 'val/loss': 0.6}
    05_define_metric [online] SILENT-DROP summary='max'
    05_define_metric [online] SILENT-DROP step_metric recorded -- nowhere in config/meta/events
    05_define_metric [local] SILENT-DROP summary='min' -- {'val/acc': 0.7, 'val/loss': 0.6}
    05_define_metric [local] SILENT-DROP summary='max'
    05_define_metric [local] SILENT-DROP step_metric recorded -- nowhere in config/meta/events
    06_table [online] PASS        table stored -- ['table samples {"columns": ["prompt", "completion", "score"], "data": [["2+2", "4", 1.0], ["3+3", "
    06_table [online] PASS        dataframe table stored
    06_table [local] PASS        table stored -- ['table samples {"columns": ["prompt", "completion", "score"], "data": [["2+2", "4", 1.0], ["3+3", "
    06_table [local] PASS        dataframe table stored
    07_image [online] PASS        numpy image stored -- ['sample']
    07_image [online] SILENT-DROP list of images stored
    07_image [online] SILENT-DROP PIL image stored
    07_image [local] PASS        numpy image stored -- ['sample']
    07_image [local] SILENT-DROP list of images stored
    07_image [local] SILENT-DROP PIL image stored
    08_histogram [online] PASS        Histogram -- {'raw': 'histogram', 'w': 'histogram', 'w_np': 'histogram'}
    08_histogram [online] PASS        np_histogram
    08_histogram [online] PASS        raw array -> histogram
    08_histogram [local] PASS        Histogram -- {'w': 'histogram', 'w_np': 'histogram', 'raw': 'histogram'}
    08_histogram [local] PASS        np_histogram
    08_histogram [local] PASS        raw array -> histogram
    11_watch_torch [online] PASS        gradient stats -- ['grad_norm/total', 'layers/0/grad_norm', 'layers/1/grad_norm', 'loss']
    11_watch_torch [online] SILENT-DROP parameter stats (log='all')
    11_watch_torch [local] PASS        gradient stats -- ['grad_norm/total', 'layers/0/grad_norm', 'layers/1/grad_norm', 'loss']
    11_watch_torch [local] SILENT-DROP parameter stats (log='all')
    16_env_offline_dir_silent [online] SILENT-DROP run under WANDB_DIR -- found: ['obs/runs/compat/offline-dir']
    16_env_offline_dir_silent [online] SILENT-DROP WANDB_SILENT: no stderr -- modgrad: run compat/offline-dir -> obs/runs/compat/offline-dir (view: modgrad-se
    16_env_offline_dir_silent [local] SILENT-DROP run under WANDB_DIR -- found: ['obs/runs/compat/offline-dir']
    16_env_offline_dir_silent [local] SILENT-DROP WANDB_SILENT: no stderr -- modgrad: run compat/offline-dir -> obs/runs/compat/offline-dir (view: modgrad-se
    17_disabled [online] PASS        nothing stored
    17_disabled [local] PASS        nothing stored
    19_log_values [online] PASS        nested + numpy scalars -- {'flag': 1.0, 'n': 7.0, 'train/loss': 0.5, 'train/lr': 0.001}
    19_log_values [online] PASS        commit=False merges with the next log -- {'partial': 1.0, 'rest': 2.0}
    19_log_values [online] PASS        string -> event
    19_log_values [online] PASS        explicit step then implicit -- [0, 1, 2, 10]
    19_log_values [local] PASS        nested + numpy scalars -- {'flag': 1.0, 'n': 7.0, 'train/loss': 0.5, 'train/lr': 0.001}
    19_log_values [local] PASS        commit=False merges with the next log -- {'partial': 1.0, 'rest': 2.0}
    19_log_values [local] PASS        string -> event
    19_log_values [local] PASS        explicit step then implicit -- [0, 1, 2, 10]
    21_alert_save [online] PASS        alert event
    21_alert_save [online] SILENT-DROP saved file stored -- ['arrays.jsonl', 'config.json', 'events.jsonl', 'metrics.jsonl', 'summary.json']
    21_alert_save [local] PASS        alert event
    21_alert_save [local] SILENT-DROP saved file stored -- ['arrays.jsonl', 'config.json', 'events.jsonl', 'metrics.jsonl', 'summary.json']
    23_reinit_loop [online] PASS        3 runs -- [0, 1, 2]
    23_reinit_loop [local] PASS        3 runs -- [0, 1, 2]
    24_media_other [online] SILENT-DROP html
    24_media_other [online] SILENT-DROP audio
    24_media_other [online] SILENT-DROP video
    24_media_other [local] SILENT-DROP html
    24_media_other [local] SILENT-DROP audio
    24_media_other [local] SILENT-DROP video
    25_summary_semantics [online] PASS        explicit override wins -- {'eval': {'acc': 0.75}, 'exit_code': 0, 'loss': 0.01, 'step_i': 2.0}
    25_summary_semantics [online] PASS        int scalars get a summary
    25_summary_semantics [online] PASS        nested + numpy
    25_summary_semantics [local] PASS        explicit override wins -- {'eval': {'acc': 0.75}, 'exit_code': 0, 'loss': 0.01, 'step_i': 2.0}
    25_summary_semantics [local] PASS        int scalars get a summary
    25_summary_semantics [local] PASS        nested + numpy
