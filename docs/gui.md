# Dbot desktop guide

## First launch

Launch **Dbot** from the application menu or run `dbot-gui`. The lower-left status reads **엔진 연결됨** once connected. Dbot reuses the running engine or starts `dbot daemon` if there is no listener. Use **엔진 설정** to check the connection and see which backend is active.

![First launch: empty session list and connected PTY engine](img/first-launch.png)

## Install the agent skill

Open **에이전트 스킬** in the left rail, tick the agents and options to set up (detected agents are pre-checked; unavailable ones are greyed out; options are herdr integration and adding dbot to OMP `skills.includeSkills`), then click **설치**. Rows are grouped by harness and distinguish skill links from slash commands, and the OMP allowlist has its own row. Missing agent configurations are skipped; existing configurations can get new `skills` or `commands` folders. Scroll the list to see all agents. Choose **업데이트** for an available update or **제거** to remove only managed files. A conflicting file, directory, or link stays in place unless you confirm **덮어쓰기**; the previous entry is backed up and its path is shown.

The same button also sets up **Herdr 플러그인** (the terminal mission board) and **herdr-app 모드** (the desktop mission panel). The plugin needs `herdr` on `PATH`; the mod needs the Herdr app's `mods` directory. Both work with Dbot's default PTY backend: Enter in the terminal board or selecting a task in the desktop panel shows its recent output. To attach to a Herdr terminal, opt in to `backend = "herdr"`.

![Skill links and slash commands grouped by agent harness](img/skill-installed.png)

## Create a session

Click **＋ 새 세션**. Enter a name and choose a working folder or type its path. For a Git repository, enter a branch to start a linked worktree without changing the original checkout. Leave the branch blank to use the working folder directly. Add collaboration rules as notes and use **먼저 읽을 파일 추가** for files the lead and workers should read.

Select a BOT agent (`omp`, `claude`, or `codex`), optionally choose a model, and set effort. Leave the model blank for the CLI default. Click **세션 만들기** (Create session). Use **세션 설정** to adjust settings later; model changes do not retarget existing named workers.

![Filled session form: folder, notes, context picker, lead, model and effort](img/session-form.png)

## Chat, missions, and workers

Type an outcome into chat. The lead can answer directly or start a mission. Select the mission card and review its proposed slices before **계획 승인** (Approve) or **반려** (Reject) with a reason. Use **재시도** on an eligible failed, blocked, or stalled task; **취소** stops the mission after confirmation. Answer workers in the inline question field. **BOT 중지** stops the current lead turn and clears queued messages.

![Lead chat, plan approval card, and live mission graph](img/mission.png)

Select a worker node to inspect its output, prompt, and result. A worker hosted in Orca opens via **Orca에서 열기**. The graph connects phase columns, follows new columns as work progresses, and draws dependencies between implementation slices. Collapse it for more chat room. Use **단독 실행** in the rail to inspect jobs started with `dbot run` outside a session.

![Worker panel showing terminal output](img/worker-panel.png)

![Completed mission and connected worker graph](img/mission-done.png)

![Standalone run waiting on a worker question](img/solo-run.png)

When an OMP, Pi or Claude Code session is in dbot mode (`/dbot-mode on` or `/dbot <task>`), a **dbot 모드** line above the mission list names its harness, short id, active runs and folder. Missions and runs it starts show where they came from. Sessions drop off when the agent process exits, after `/dbot-mode off`, or after three hours without a turn.

## Attachments and usage

In chat or a running worker's inbox, use **파일 첨부**, paste a clipboard image, or drag in files. Check the draft before sending. Chat attachments go to the lead; inbox attachments go to the selected worker. Small raster images get a thumbnail. Click a saved attachment to open it with the desktop's file handler.

![Files chosen through the portal and a pasted image in the chat draft](img/attachment-draft.png)

[Saved PNG preview](img/attachment-preview.png)
[Worker inbox draft with an attached image](img/worker-inbox.png) · [Dragged file in a chat draft](img/native-drag-drop.png)

Open **엔진 설정** for the **AI 사용량** meter. Automatic refresh runs at most every two minutes and only while the panel is open and the window is active. Use **새로 고침** to request a fresh reading. Providers without usage reporting may have no entry.

## Keyboard

| Key | Action |
| --- | --- |
| Enter | Send chat or submit an inline answer; composing text is not sent. |
| Shift+Enter | Insert a newline in chat. |
| Esc | Close the session form, worker panel, engine settings, or mission confirmation. |
| Left/Right | Move between tabs while a worker-panel tab has focus. |

[Install and troubleshooting](../README.md)
