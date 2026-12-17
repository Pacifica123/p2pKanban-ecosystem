"""Compare reports for the same route and data size."""
from pathlib import Path
from statistics import median
import argparse, json

def read(path):
    report=json.loads(path.read_bytes())
    if report.get('schema') not in (1,'network.controls/2') or report.get('status','pass')!='pass':
        raise ValueError(f'{path} · нет завершённого прогона')
    rows=report['rows']
    if [x['level'] for x in rows] not in [list(range(6)),list(range(7))] or any(x['status']!='pass' for x in rows):
        raise ValueError(f'{path} · неполный отчёт')
    d=[x['data'] for x in rows]
    metrics={}
    for r in d[0]:
        if r['variant']=='engine':
            metrics['L0 '+r['mode']+' #'+str(r['round'])]=r['finish_ms']
    for row in d[1]['rows']:
        metrics['L1 '+str(row['bytes_each_way'])+' B']=row['rtt_ms']
    for level,fields in [(2,['encode_ms','rtt_ms','decode_ms']),(3,['sign_ms','verify_ms','seal_ms','decrypt_ms']),(4,['merge_ms','projection_ms'])]:
        for key in fields:
            metrics[f'L{level} {key}']=d[level][key]
    for i in range(5,len(d)):
        for t in d[i]['trials']:
            if not t['applied']:
                raise ValueError(f'{path} · нет применения')
            metrics[f"L{i} RX hold={t['hold_ms']}"]=t['first_rx_ms']
    profile=(report.get('node','browser'),len(d),d[1]['route'],d[2]['count'],d[3]['count'],d[4]['received'],tuple(metrics))
    return profile,report['sha256']+report.get('engine_sha256',''),metrics

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--before',nargs='+',type=Path,required=True)
    parser.add_argument('--after',nargs='+',type=Path,required=True)
    args=parser.parse_args()
    before,after=([read(f) for f in files] for files in (args.before,args.after))
    if len({x[0] for x in before+after})!=1:
        parser.error('Разные профили, уровни, версии Node или маршруты')
    for name,group in [('A',before),('B',after)]:
        if len({x[1] for x in group})!=1:
            parser.error('Внутри серии разные сборки')
        print(name,len(group),'×',group[0][1][:16],group[0][1][64:80])
    if min(len(before),len(after))<3:
        print('Только диагностика · менее трёх повторов. Для парных выводов используйте /study.')
    def center(group,k):
        v=[x[2][k] for x in group]
        m=median(v)
        return m,median(abs(x-m) for x in v)
    print(f"{'Медианы, мс':<26} {'A':>10} {'B':>10} {'B − A':>10} {'MAD A':>10} {'MAD B':>10}")
    for k in before[0][2]:
        (a,ma),(b,mb)=(center(group,k) for group in (before,after))
        print(f'{k:<26} {a:10.2f} {b:10.2f} {b-a:+10.2f} {ma:10.2f} {mb:10.2f}')

if __name__=='__main__':
    main()
