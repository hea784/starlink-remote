"""一键启动：信令服务器 + 被控端 agent + 控制端 UI。"""
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
SERVER = os.path.join(HERE, "server")
PY = sys.executable


def start(script, args=()):
    env = dict(os.environ)
    env["PYTHONPATH"] = SERVER + os.pathsep + env.get("PYTHONPATH", "")
    return subprocess.Popen([PY, os.path.join(SERVER, script), *args], env=env,
                            cwd=SERVER, creationflags=subprocess.CREATE_NEW_CONSOLE)


def main():
    print("启动信令服务器 :8765 …")
    start("signaling.py")
    time.sleep(1.5)
    print("启动被控端 agent DEMO-PC / 123456 …")
    start("agent.py", ["DEMO-PC", "123456"])
    time.sleep(1.5)
    print("启动控制端 UI …")
    start("controller.py")
    print("全部启动完成。")


if __name__ == "__main__":
    main()
