| case | what | wandb-online | online | local | notes (modgrad) |
|---|---|---|---|---|---|
| 01_basic_loop | init(project,name,group,tags,notes,config=argparse) + log(step=,commit=False) + summary + finish | PASS | PASS | PASS |  |
| 02_context_manager | with wandb.init() as run: run.log(...) ; exception inside -> exit_code 1 | PASS | PASS | PASS |  |
| 03_resume_id | init(id=...), finish, then init(id=..., resume='allow') continues the step count; run.resumed | PASS | PASS | PASS |  |
| 04_config_access | wandb.config.x attribute access/assignment, update(), setdefaults, allow_val_change, as_dict | PASS | PASS | PASS |  |
| 05_define_metric | define_metric(step_metric=, summary='min'/'max', glob) and the summary it implies | PASS | PASS | PASS |  |
| 06_table | wandb.Table(columns, data) + add_data, logged; dataframe table | PASS | PASS | PASS |  |
| 07_image | wandb.Image(numpy HxWx3 uint8, caption=), a list of Images (Lightning's log_image), PIL image | PASS | PASS | PASS |  |
| 08_histogram | wandb.Histogram(np array), Histogram(np_histogram=), raw numpy array and torch tensor | PASS | PASS | PASS |  |
| 09_plot | wandb.plot.line / scatter / bar / histogram / line_series / confusion_matrix | PASS | PASS | PASS |  |
| 10_artifact | wandb.Artifact add_file/add_dir + log_artifact + use_artifact(...).download() | FAIL | PASS | PASS | wandb-online: wandb.errors.errors.CommError: input: modgrad-obs: the W&B operation "ArtifactMembershipByName" is not supported by this server |
| 11_watch_torch | wandb.watch(model, log='all', log_freq=1) on a tiny CPU torch model | PASS | PASS | PASS |  |
| 12_hf_trainer | HF Trainer(report_to='wandb') with a tiny from-config model (script swapped the import only) | PASS | PASS | PASS |  |
| 13_lightning | Lightning Trainer(logger=WandbLogger(project=...)) (script swapped the import only) | PASS | PASS | PASS |  |
| 14_api_read | wandb.Api().runs('<project>'), api.run(path), run.history(), run.summary, run.config | FAIL | PASS | PASS | wandb-online: wandb.sdk.lib.service.service_connection.WandbApiFailedError: input: modgrad-obs: the W&B operation "Runs" is not supported by this server |
| 15_env_vars | WANDB_PROJECT / WANDB_NAME / WANDB_RUN_GROUP / WANDB_TAGS / WANDB_NOTES / WANDB_JOB_TYPE / WANDB_RUN_ID / WANDB_ENTITY | PASS | PASS | PASS |  |
| 16_env_offline_dir_silent | WANDB_MODE=offline + WANDB_DIR=<dir> + WANDB_SILENT=true: written under WANDB_DIR, nothing printed | PASS | PASS | PASS |  |
| 17_disabled | WANDB_MODE=disabled: every call is a no-op, nothing raises, nothing stored | PASS | PASS | PASS |  |
| 18_sweep_agent | wandb.sweep(grid config) + wandb.agent(sweep_id, function=train, count=3); train reads wandb.config | FAIL | PASS | PASS | wandb-online: wandb.errors.errors.CommError: input: modgrad-obs: the W&B operation "UpsertSweep" is not supported by this server |
| 19_log_values | log(): nested dicts, numpy/torch scalars, None/NaN, strings, '_step' key, wandb.log(commit=False) then wandb.log() | PASS | PASS | PASS |  |
| 20_run_attrs | run attributes people read/write: name setter, tags/notes setters, start_time, resumed, settings, project_url, sweep_id, _label | PASS | PASS | PASS |  |
| 21_alert_save | wandb.alert(level=AlertLevel.WARN), wandb.save('*.ckpt', policy='end'), run.log_code() | PASS | PASS | PASS |  |
| 22_misc_api | wandb.require, wandb.Settings(...), wandb.login(key=), wandb.errors.*, wandb.sdk / wandb.wandb_run imports | FAIL | PASS | PASS | wandb-online: wandb.errors.errors.AuthenticationError: Failed to authenticate with http://127.0.0.1:56827: modgrad-obs: the API key is not a valid token for this server (WAND |
| 23_reinit_loop | several runs in one process: for seed in ...: wandb.init(reinit=True) ... run.finish() | PASS | PASS | PASS |  |
| 24_media_other | wandb.Html, wandb.Audio(np), wandb.Video(np), wandb.Object3D, wandb.Molecule/Plotly references | PASS | PASS | PASS |  |
| 25_summary_semantics | summary: last value of logged scalars, explicit override wins, nested dict update, numpy value | PASS | PASS | PASS |  |

- wandb-online: PASS 21, FAIL 4
- online: PASS 25
- local: PASS 25
