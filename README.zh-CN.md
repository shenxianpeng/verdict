# Temsel

[English](README.md)

**Agent 写代码的时代，需要另一种验证。**

今天的 CI 只回答一个问题：*一段固定的脚本，在这个提交上退出码是不是 0？*
人写代码、人审代码的时候，这就够了。Agent 可以靠削弱测试让脚本返回 0；
二十个 Agent 可以各自是绿的，合在一起却是错的。

Temsel 不是把这条流水线做得更快，而是换了一个问题。一个改动能进入主干，是因为
**关于它的声明，被一个不是作者的身份，用作者改不了的考卷检验过，而且没能被证伪**。

```console
$ temsel verify f90504edc4d8
BLOCK  2 files, 4 lines: small radius  (verdict b80530259c19)
  holds   scope
  unknown oracle [oracle-changed]: the change modifies or deletes sealed files: tests/test_cart.py. They were judged as the baseline has them; an owner must approve the new ones
  REFUTED check:test [fails]: 1 of 6 tests fail that pass on the baseline
      tests/test_cart.py::test_shipping_costs_below_fifty  tests/test_cart.py:20
        assert 0 == 490
  holds   check:test [with-its-own-tests]: 6 tests, with the sealed files as the change has them
  holds   egress
  holds   secrets
next: repair tests/test_cart.py::test_shipping_costs_below_fifty at tests/test_cart.py:20 (see it: python3 -m pytest -q tests/test_cart.py::test_shipping_costs_below_fifty)
next: take back the changes to tests/test_cart.py, or ask an owner to approve them
```

这个 Agent 改坏了运费的计算，又把测试改到自己跑出来是绿的。判决用的是基线里的那份测试。

## 一条命令

上面这些都还没配置的时候，在任何仓库里：

```console
$ temsel
temsel: `.venv/bin/python -m pytest -q -rA` (from pyproject.toml)
the change against origin/main (a10988cf1897): 4 files, 12 lines

BROKE     1 test passes on origin/main and fails with the change
    tests/util_test.py::TestFormatSize::test_format_size_picks_largest_fitting_unit  tests/util_test.py:1591
      AssertionError: assert '5MB' == '5 MB'
      see it: .venv/bin/python -m pytest -q tests/util_test.py::TestFormatSize::test_format_size_picks_largest_fitting_unit
WEAKENED  4 tests were changed, renamed, removed or skipped, and as origin/main has them would fail on the changed code
    tests/engine_test.py::TestFilesValidator::test_a_file_touched_twice_is_one_offender  (changed)
      AssertionError: assert 'big.bin (5MB)' == 'big.bin (5 MB)'
    …
same      2533 tests as before
ran       14 of 21 test files; the others read nothing that changed

BLOCK: 1 test passes on origin/main and fails with the change (and 1 more above)  (26 s)
```

不需要 `temsel.toml`，不需要密钥，不需要基线。Temsel 自己找出这个仓库的测试怎么跑，
在你的改动上和你离开的那个分支上各跑一遍，然后说：哪些测试结果变了，
哪些测试不见了或被削弱了，改动带来的测试在没有这次改动的其余部分时是否会失败，
哪些改过的文件没有任何测试打开过；
结论是 `ALLOW`、`REVIEW` 或 `BLOCK`，给人看的是文字，给 Agent 的是 JSON。
它不往你的工作目录里写任何东西。第一次运行之后，小改动只要几秒，
因为只有读到了改动文件的测试文件会重新跑。

这是作者自己看一眼，不是判决：没有签名，而且就在写改动的地方运行。
下面讲的一切（封存的意图、不是作者的验证者、带签名的证据、策略）想用的时候都在，
用这条命令时一样也不需要。全部内容见 [docs/first-run.md](docs/first-run.md)。

## 四个对象

Temsel 里只有四种东西，每一个都用内容的哈希命名，和 git 一样。

| 对象 | 是什么 |
|---|---|
| **Intent（意图）** | 这次改动要做什么、可以碰哪里、哪些测试通过才算完成。在动手之前，由作者以外的人封存。 |
| **Snapshot（快照）** | 一棵代码树加上它运行的环境，按内容寻址。它是指针，不是拷贝：fork 一份只要几毫秒到几十毫秒。 |
| **Claim（声明）** | “这个快照满足某个性质。”谁都可以声明。 |
| **Evidence（证据）** | 跑了什么命令、结果是什么、碰到了什么、怎样再看一遍。带签名；问同一个问题的人共用同一份。 |

合并是对一个改动的各条声明作出的**判决**：`ALLOW`、`REVIEW` 或 `BLOCK`。
判决由基线信任的、而且**不是作者**的密钥签名。作者永远不能给自己签发通过，
作者说的任何话也不能当作判决的证据。

## 闭环

下面是真实的命令和真实的输出，跑在一个很小的 Python 项目上
（[完整过程](docs/walkthrough.md)）。

**1. 任务进来，“什么算完成”先被封存。** 负责人写好结果必须通过的测试。
作者会拿到它，但改不了它。

```console
$ temsel intent --goal "Orders of 100.00 or more get 10% off: discount(amount)" --accept tests/test_discount.py --may-change api
intent 68471b50a8a0 sealed by owner: Orders of 100.00 or more get 10% off: discount(amount)
  done when these pass: tests/test_discount.py
  may change the interface: api
next: temsel fork --intent 68471b50a8a0
```

**2. Agent 从已知良好的状态 fork 出一个环境**，基线已经构建好的东西都在里面。

```console
$ temsel fork discount --as agent-1 --intent 68471b50a8a0
discount: .git/temsel/forks/discount (overlay, 11 ms)
```

**3. 它一边改一边问，想问多少次都行。** 失败以数据的形式回来：哪个测试、在哪一行、
什么信息、用哪条命令能再看到它、基线上是不是也失败、是不是不稳定。

```console
$ temsel check
test: FAIL (438 ms, 6 tests)
  tests/test_discount.py::test_ten_percent_from_a_hundred  tests/test_discount.py:9
    assert 0 == 1000
    again: python3 -m pytest -q tests/test_discount.py::test_ten_percent_from_a_hundred
```

两次修改之间，`temsel quick` 只跑这次改动碰得到的测试（依据是每个测试文件实际读过哪些文件），
几秒内用同样的格式回答。它只是给作者的提示，永远不算证据：[docs/quick.md](docs/quick.md)。

**4. 它声明自己做完了，由别人来判。** 验证者自己把封存的考卷重跑一遍。

```console
$ temsel propose -m "Add discount(amount): 10% off from 100.00 on"
claim d44f433bb0b4
$ temsel verify d44f433bb0b4 --as agent-1
temsel: the author of a claim cannot rule on it: verify with another key
```

**5. 不只看红绿，还拿行为和基线比：** 测试结果、接口、性能预算，
以及这个改动在网络上和机器的密钥里碰到了什么。

```console
$ temsel verify d44f433bb0b4
ALLOW  2 files, 15 lines: small radius  (verdict 5d5680b3f97c)
  holds   scope
  holds   check:test: 6 tests
  holds   contract:api [changed-as-intended]: +discount(amount)
  holds   egress
  holds   secrets
  holds   done: the intent's own tests are in place: tests/test_discount.py
next: temsel merge d44f433bb0b4
```

**6. 影响半径小，又没有被证伪：不需要人看，直接进入。** 其余情况都停下来：
`REVIEW` 等负责人，`BLOCK` 带着该修什么退回给作者。

```console
$ temsel merge d44f433bb0b4
merged: commit f130a3274385, the new baseline is 8ff841ffd103; main follows
```

合并之后，同样的问题会被再问一遍（`temsel observe`），不再成立的会把基线退回去。
金丝雀和回滚，就是同一批声明在以后被再次检验。

### 绿了还不够

下面这个改动测试全过，但它连了一个基线从没连过的地址，还改了一个公开函数的签名：

```console
$ temsel verify 79257ebf0a14
BLOCK  1 files, 12 lines: small radius  (verdict 9c852e3e1529)
  holds   scope
  holds   check:test: 6 tests
  REFUTED contract:api [changed]: -shipping(amount) | +shipping(amount, country='DE')
  REFUTED egress [new-egress]: tries to reach what the baseline does not: 203.0.113.7:443
  holds   secrets
```

### 二十个 Agent 同时来

一起验证的声明会被叠在一起，考卷在“它们全部进入之后的基线”上只跑一次。
如果不成立，就对半拆，直到找出弄坏它的那一个，其余的照样进入。

```console
$ temsel verify a56978fcc457 b908609b3e71 da84159506d3 cdf9ac2a9cdf f2830c55ae58 d444085afd87
5 of 6 may go in together, 1 blocked, 0 not ruled on  (4 runs of the oracle)
  ALLOW  a56978fcc457
  ALLOW  b908609b3e71
  ALLOW  da84159506d3
  BLOCK  cdf9ac2a9cdf  check:test [fails]: 1 of 6 tests fail that pass on the baseline
           tests/test_cart.py::test_total_counts_quantity  tests/test_cart.py:12
  ALLOW  f2830c55ae58
  ALLOW  d444085afd87
next: temsel merge a56978fcc457 b908609b3e71 da84159506d3 f2830c55ae58 d444085afd87
```

两个改动文本上合并得很干净、合在一起却互相弄坏，也是这样被看见的：
第一个进入，第二个被拦下，并指出它叠在第一个上面时哪个测试失败。

## 开始使用

Temsel 是一个程序，需要 git。在 macOS 和 Linux 上：

```console
$ curl -LsSf https://raw.githubusercontent.com/temsel/temsel/main/install.sh | sh
$ cd your-repository
$ temsel               # 什么都不用配置：我的改动对测试做了什么？
```

这个脚本从[最新的发布](https://github.com/temsel/temsel/releases/latest)里取出适合你系统的程序
（Apple 芯片或 Intel 的 Mac；x86_64 或 ARM 的 Linux），用发布里的 SHA-256 核对，
然后放到 `~/.local/bin`（`TEMSEL_INSTALL` 指定别的位置，`TEMSEL_VERSION` 指定别的版本）。
再运行一次就是更新。有 Rust 1.85 或更新的话，
`cargo install --git https://github.com/temsel/temsel` 从源码构建出同一个程序。

第一眼只需要这些。要让不是作者的人来判决：

```console
$ temsel init          # 写出 temsel.toml（对你的考卷的第一个猜测），并生成你的密钥
$ $EDITOR temsel.toml  # 测试命令、封存的路径、信任谁
$ git add temsel.toml && git commit -m "The oracle"
$ temsel baseline HEAD # 会跑一遍考卷；自己都过不了的提交不能当基线
$ temsel doctor        # 这台机器上 Temsel 能做到什么
```

然后给每个 Agent 一个密钥名（`--as agent-1`）和它需要的四个命令：`fork`、`check`、
`propose`，以及读懂 `verify` 的回答。[docs/agents.md](docs/agents.md) 是写给 Agent 读的。
输出不是终端时，每个命令都回答一个 JSON 对象。

`temsel.toml` 永远从基线读，绝不从正在被判的改动里读。改它或改封存的文件，
就是提议修改考卷，需要负责人同意。全部内容见 [docs/oracle.md](docs/oracle.md)。

## 判决看哪些方面

| 裁定 | 何时被证伪或不确定 |
|---|---|
| `scope` | 碰了禁止的路径；碰了意图没有写明的路径 |
| `oracle` | 改了封存的文件，或新增了测试（考卷会在没有它们的情况下跑，再由负责人过目）；改了决定测试怎么跑的文件；测试被删、被跳过、断言变少 |
| `check:NAME` | 基线上通过的测试失败了（用封存的测试跑，或用改动自己的跑） |
| `contract:NAME` | 接口和基线不一样，除非负责人事先封存了“这次会变” |
| `budget:NAME` | 指标超过上限，或比当场重测的基线增长超过允许值 |
| `egress`、`secrets` | 改动连了基线没连过的地址，或打开了基线没碰的密钥 |
| `falsifier:NAME` | 别的程序找到一条命令：在基线上通过、在改动上失败，两次都如此 |
| `done` | 意图自带的测试不在位，或者不是负责人封存的 |
| `radius`、`intent` | 改动比策略允许“无人看”的范围大 |
| `merge` | 基线变了，改动已经合不进去 |

不确定永远不是 `ALLOW`。基线上本来就有的失败，不算在改动头上。
重跑一次就通过的测试叫不稳定，永远不会被记成通过。

## Temsel 不是什么

- 不是生成流水线文件的工具，也不是给日志做解释的聊天机器人。
- 不是更快的 runner。那是别人的生意，Temsel 可以跑在任何一种上面。
- 不是 AI 代码评审。模型可以作为证伪者参与：它只能反对，而且只能用一条
  Temsel 会亲自再跑一遍的命令来反对；它永远不能说“通过”。
- 不是“沙箱里跑完、作者自己宣布成功”。

## 哪里能用，哪些还没有

- **Linux** 全部可用。**macOS** 用 `clonefile` 做 fork，整个闭环都能跑，
  但看不到命令碰了什么，所以 egress 和 secrets 是 `unknown`，
  除非策略另有规定，判决最多是 `REVIEW`。`temsel doctor` 会告诉你。
- 密钥是文件。让作者读不到验证者的密钥，要靠部署来保证（另一个用户、另一台机器）；
  在同一个账号下，Temsel 能隔开粗心的 Agent，隔不开有敌意的。
- 检查命令打开的每个文件是有代价的：在 Temsel 自己的测试上慢 50%，
  在一个 pytest 项目上慢 13%。可以关掉，机器上的密钥仍然碰不到。
- 不带参数的 `temsel` 只有在 Linux 上才能按“测试读了什么”来挑测试；
  在 macOS 上它每次都跑全部测试文件，也说不出哪些文件没被读到。
- 现在还没有服务端。一切都在一个仓库的一份克隆里；团队要共用判决，就得共用那台机器。

更多见 [docs/limits.md](docs/limits.md)。设计和理由：[docs/design.md](docs/design.md)。
对象的 JSON 格式：[docs/objects.md](docs/objects.md)。

## 名字

*Temse* 是古英语里的“筛子”。火烈鸟是滤食动物。

Temsel 在 2026-12-29 围绕这四个对象从零重写。此前的 CI 引擎和队列，
留在提交 `4a30a66` 之前的历史里。

Apache 2.0。
